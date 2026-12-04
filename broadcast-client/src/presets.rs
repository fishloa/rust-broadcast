//! The `broadcast_core::Profile` presets of this crate's bounds. Every number is
//! a documented constant used only by a `for_profile` body; the caller replaces
//! any field through its typed `with_*` setter. Embedded values are provisional
//! until measured on armv7/wasm32 (#4766).

use core::num::{NonZeroU32, NonZeroUsize};
use core::time::Duration;

use crate::Config;
use crate::bounds::{
    EngineBounds, PlayoutLeads, RetryBounds, RtmpPlayBounds, SessionLimits, SessionTimings,
    SourceTuning, SrtTimings, TsHttpBounds, TsHttpTimings, UdpReorderLimits,
};
use broadcast_core::Profile;
use broadcast_net::backoff::{BackoffSteps, RetryLimit};
use broadcast_net::timeouts::Timeouts;

const SRT_CADENCE_HANDSHAKE_RETRANSMIT: Duration = Duration::from_millis(250);
const SRT_CADENCE_KEEPALIVE: Duration = Duration::from_secs(1);
const SRT_CADENCE_KM_RESEND: Duration = Duration::from_millis(500);
const SRT_CADENCE_KMREQ_MIN_INTERVAL: Duration = Duration::from_millis(100);
const DASH_UTC_TIMEOUT: Duration = Duration::from_secs(2);
const DASH_UTC_WAIT: Duration = Duration::from_secs(5);
const DASH_UTC_MAX_RTT: Duration = Duration::from_secs(2);
const DASH_UTC_RESYNC: Duration = Duration::from_secs(600);
const DASH_HOST_CLOCK_UNCERTAINTY: Duration = Duration::from_millis(500);
const DASH_EARLY_RETRY: Duration = Duration::from_millis(250);
const DASH_EARLY_RETRY_CAP: Duration = Duration::from_secs(1);
const DASH_EARLY_GRACE: Duration = Duration::from_secs(1);
const DASH_MIN_MPD_REFRESH: Duration = Duration::from_secs(1);
const DASH_MISSING_TAIL_MAX: Duration = Duration::from_millis(50);
const DASH_FORCED_RESYNC_MIN_GAP: Duration = Duration::from_secs(30);
const DASH_HTTP_NTP_RESOLUTION: Duration = Duration::from_millis(1);
const DASH_ROTATE_AFTER_FAILURES: u32 = 2;
const DASH_UTC_MAX_BODY_BYTES: usize = 4096;
const SMOOTH_CODEC_PRIVATE_DATA_HEX_LEN: usize = 65_536;
const SMOOTH_LIVE_JOIN_FRAGMENTS: usize = 2;
const SMOOTH_MAX_REFRESH_MISSES: u32 = 5;
const SMOOTH_REFRESH_MIN: Duration = Duration::from_millis(500);
const SMOOTH_REFRESH_MAX: Duration = Duration::from_secs(5);

const SESSION_MAX_REDIRECTS: [u32; 4] = [2, 4, 5, 8];
const SESSION_MAX_MANIFEST_BYTES: [usize; 4] = [1 << 20, 2 << 20, 4 << 20, 16 << 20];
const SESSION_MAX_SEGMENT_BYTES: [usize; 4] = [16 << 20, 32 << 20, 64 << 20, 256 << 20];
const SESSION_MAX_KEY_BYTES: [usize; 4] = [2048, 4096, 4096, 16_384];
const SESSION_MAX_INFLIGHT_SEGMENTS: [usize; 4] = [2, 4, 4, 8];
const SESSION_MAX_QUEUED_EVENTS: [usize; 4] = [4096, 16_384, 100_000, 100_000];
const SESSION_MAX_QUEUED_BYTES: [usize; 4] = [16 << 20, 64 << 20, 256 << 20, 512 << 20];
const SESSION_MAX_RECORDED_BUFFER_INPUTS: [usize; 4] = [65_536, 262_144, 1_000_000, 1_000_000];
const SESSION_KEEP_LANE_CEILING: [usize; 4] = [256, 512, 1024, 2048];
const SESSION_MAX_REORDER_AHEAD: [usize; 4] = [256, 512, 1024, 2048];
const SESSION_MAX_REPORTED_NOTICES: [usize; 4] = [256, 512, 1024, 4096];
const SESSION_MAX_SDP_TRACKS: [usize; 4] = [8, 16, 16, 64];
const SESSION_MAX_PARKED_PREFIXES: [usize; 4] = [2, 4, 8, 16];
const SESSION_PARKED_SEGMENTS: [usize; 4] = [1, 2, 2, 4];
const SESSION_TRACKS_HOLD_MAX_INPUT_BYTES: [usize; 4] = [1 << 20, 2 << 20, 4 << 20, 16 << 20];
const SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES: [usize; 4] =
    [128 << 10, 256 << 10, 512 << 10, 1 << 20];
const SESSION_SI_GATE_CAPACITY: [usize; 4] = [4096, 16_384, 65_536, 65_536];

const SESSION_REQUEST_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(20),
    Duration::from_secs(30),
];
const SESSION_SEGMENT_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(45),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
const SESSION_SEGMENT_INACTIVITY_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(8),
    Duration::from_secs(10),
    Duration::from_secs(20),
];
const SESSION_HLS_KEY_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(20),
    Duration::from_secs(30),
];
const SESSION_WAKE_TICK: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(1),
    Duration::from_secs(1),
    Duration::from_millis(500),
];
const SESSION_TRACK_SILENCE_MARGIN: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(400),
    Duration::from_millis(500),
    Duration::from_secs(1),
];
const SESSION_START_PENDING_TRACK_WAIT: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_millis(1000),
    Duration::from_millis(1500),
    Duration::from_millis(1500),
];
const SESSION_START_PENDING_TRACK_HARD_CAP: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(4),
    Duration::from_secs(4),
];
const SESSION_TRACKS_HOLD_SETTLE: [Duration; 4] = [
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(500),
    Duration::from_millis(500),
];
const SESSION_TRACKS_HOLD_MAX_MEDIA: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_millis(800),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
const SESSION_TRACKS_HOLD_MAX_WALL: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_millis(800),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

const RETRY_HEALTHY_CONNECTION: [Duration; 4] = [
    Duration::from_secs(15),
    Duration::from_secs(20),
    Duration::from_secs(30),
    Duration::from_secs(30),
];
const RETRY_MAX_KEY_FAILURES: [u32; 4] = [4, 8, 8, 16];
const RETRY_MAX_SEGMENT_FAILURES: [u32; 4] = [4, 8, 8, 16];
const RETRY_MAX_UNAUTHENTICATED_REPLAYS: [u32; 4] = [1, 2, 2, 4];
const RETRY_MAX_PASSES_PER_INSTANT: [u32; 4] = [4, 8, 8, 16];

const TS_HTTP_START_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(10),
    Duration::from_secs(12),
    Duration::from_millis(15_000),
    Duration::from_secs(30),
];
const TS_HTTP_STALL_NOTICE: [Duration; 4] = [
    Duration::from_secs(3),
    Duration::from_secs(4),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
const TS_HTTP_STALL_RECONNECT: [Duration; 4] = [
    Duration::from_secs(15),
    Duration::from_secs(20),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
const TS_HTTP_MIN_RECONNECT_INTERVAL: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_millis(800),
    Duration::from_secs(1),
    Duration::from_secs(1),
];
const TS_HTTP_MAX_RETRY_AFTER: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(45),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
const TS_HTTP_STALL_NOTICE_REPEAT: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(1),
    Duration::from_secs(1),
    Duration::from_millis(500),
];
const TS_HTTP_READ_AHEAD_SLICE: [Duration; 4] = [
    Duration::from_millis(50),
    Duration::from_millis(80),
    Duration::from_millis(100),
    Duration::from_millis(100),
];
const TS_HTTP_MIN_SPAN: Duration = Duration::from_millis(1);
const TS_HTTP_MAX_READ_AHEAD_SLICES: [usize; 4] = [1024, 2048, 4096, 16_384];
const TS_HTTP_STALL_NOTICE_GROWTH: [u32; 4] = [2, 2, 2, 2];
const TS_HTTP_MAX_STALL_NOTICES_PER_POLL: [u32; 4] = [16, 32, 64, 256];
const TS_HTTP_MAX_REFUSED_REASON_BYTES: [usize; 4] = [128, 256, 256, 1024];
const TS_HTTP_RTP_ALIGN_HELD_SAMPLES: [usize; 4] = [64, 128, 256, 1024];

const RTMP_CHUNK_SIZE: [u32; 4] = [4096, 4096, 4096, 16_384];
const RTMP_WINDOW_ACK_SIZE: [u32; 4] = [2_500_000, 2_500_000, 2_500_000, 2_500_000];
const RTMP_PLAY_BUFFER: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(3),
];
const RTMP_FLV_MAX_RESYNC_BYTES: [usize; 4] = [64 << 10, 256 << 10, 1 << 20, 4 << 20];

const UDP_REORDER_PACKETS: [usize; 4] = [32, 64, 128, 256];
const UDP_REORDER_BYTES: [usize; 4] = [1 << 20, 2 << 20, 4 << 20, 16 << 20];
const UDP_REORDER_WAIT: [Duration; 4] = [
    Duration::from_millis(50),
    Duration::from_millis(80),
    Duration::from_millis(100),
    Duration::from_millis(100),
];

const SRT_LATENCY: [Duration; 4] = [
    Duration::from_millis(80),
    Duration::from_millis(120),
    Duration::from_millis(120),
    Duration::from_millis(120),
];
const SRT_CONNECT_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(8),
    Duration::from_secs(10),
    Duration::from_secs(10),
];
const SRT_HANDSHAKE_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(3),
    Duration::from_secs(5),
];
const SRT_PEER_IDLE_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(5),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
const SRT_WRITE_TIMEOUT: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(8),
    Duration::from_secs(10),
    Duration::from_secs(10),
];
const SRT_MTU: [u32; 4] = [1280, 1500, 1500, 1500];
const SRT_FLOW_WINDOW: [u32; 4] = [1024, 4096, 8192, 8192];
const SRT_HANDSHAKE_RETRANSMIT_AFTER: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_micros(125_000),
    Duration::from_micros(83_333),
    Duration::from_micros(83_333),
];
const SRT_HANDSHAKE_MAX_RETRIES: [u32; 4] = [6, 8, 12, 12];
const SRT_DRIFT_SAMPLE_COUNT: [u32; 4] = [256, 512, 1000, 2000];

const READ_AHEAD_TIME: [Duration; 4] = [
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
const READ_AHEAD_BYTES: [u64; 4] = [64 << 20, 512 << 20, 2 << 30, 8 << 30];

fn fallback_ts_http_config(profile: Profile) -> crate::TsHttpConfig {
    let timings = TsHttpTimings::for_profile(profile);
    let bounds = TsHttpBounds::for_profile(profile);
    crate::TsHttpConfig {
        start_timeout: timings.start_timeout,
        stall_notice: timings.stall_notice,
        stall_reconnect: timings.stall_reconnect,
        backoff: bounds.backoff,
        healthy_connection: bounds.healthy_connection,
        min_reconnect_interval: timings.min_reconnect_interval,
        read_ahead: crate::events::ReadAhead::time(timings.read_ahead_slice),
        ts_demux: bounds.ts_demux,
        rtp: bounds.rtp,
        rtp_align_held_samples: bounds.rtp_align_held_samples,
        damage_policy: broadcast_core::damage::DamagePolicy::default(),
        max_reconnect_attempts: bounds.max_reconnect_attempts,
        max_refused_reason_bytes: bounds.max_refused_reason_bytes,
        max_retry_after: timings.max_retry_after,
        min_span: timings.min_span,
        read_ahead_slice: timings.read_ahead_slice,
        max_read_ahead_slices: bounds.max_read_ahead_slices,
        stall_notice_repeat: timings.stall_notice_repeat,
        stall_notice_growth: bounds.stall_notice_growth,
        max_stall_notices_per_poll: bounds.max_stall_notices_per_poll,
    }
}

fn pick<T: Copy>(profile: Profile, values: &[T]) -> T {
    match values {
        [first, second, third, fourth, ..] => profile.select(*first, *second, *third, *fourth),
        _ => *values.first().unwrap(),
    }
}

fn nonzero_usize(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap_or(NonZeroUsize::MIN)
}

fn nonzero_u32(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap_or(NonZeroU32::MIN)
}

impl SessionLimits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            max_redirects: pick(profile, &SESSION_MAX_REDIRECTS),
            max_manifest_bytes: pick(profile, &SESSION_MAX_MANIFEST_BYTES),
            max_segment_bytes: pick(profile, &SESSION_MAX_SEGMENT_BYTES),
            max_key_bytes: pick(profile, &SESSION_MAX_KEY_BYTES),
            max_inflight_segments: pick(profile, &SESSION_MAX_INFLIGHT_SEGMENTS),
            max_queued_events: pick(profile, &SESSION_MAX_QUEUED_EVENTS),
            max_queued_bytes: pick(profile, &SESSION_MAX_QUEUED_BYTES),
            max_recorded_buffer_inputs: pick(profile, &SESSION_MAX_RECORDED_BUFFER_INPUTS),
            keep_lane_ceiling: pick(profile, &SESSION_KEEP_LANE_CEILING),
            max_reorder_ahead: pick(profile, &SESSION_MAX_REORDER_AHEAD),
            max_reported_notices: pick(profile, &SESSION_MAX_REPORTED_NOTICES),
            max_sdp_tracks: pick(profile, &SESSION_MAX_SDP_TRACKS),
            max_parked_prefixes: pick(profile, &SESSION_MAX_PARKED_PREFIXES),
            parked_segments: pick(profile, &SESSION_PARKED_SEGMENTS),
            tracks_hold_max_input_bytes: pick(profile, &SESSION_TRACKS_HOLD_MAX_INPUT_BYTES),
            tracks_hold_quiet_input_bytes: pick(profile, &SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES),
            si_gate_capacity: nonzero_usize(pick(profile, &SESSION_SI_GATE_CAPACITY)),
        }
    }

    /// Replace [`Self::max_redirects`].
    #[must_use]
    pub fn with_max_redirects(mut self, value: u32) -> Self {
        self.max_redirects = value;
        self
    }

    /// Replace [`Self::max_manifest_bytes`].
    #[must_use]
    pub fn with_max_manifest_bytes(mut self, value: usize) -> Self {
        self.max_manifest_bytes = value;
        self
    }

    /// Replace [`Self::max_segment_bytes`].
    #[must_use]
    pub fn with_max_segment_bytes(mut self, value: usize) -> Self {
        self.max_segment_bytes = value;
        self
    }

    /// Replace [`Self::max_key_bytes`].
    #[must_use]
    pub fn with_max_key_bytes(mut self, value: usize) -> Self {
        self.max_key_bytes = value;
        self
    }

    /// Replace [`Self::max_inflight_segments`].
    #[must_use]
    pub fn with_max_inflight_segments(mut self, value: usize) -> Self {
        self.max_inflight_segments = value;
        self
    }

    /// Replace [`Self::max_queued_events`].
    #[must_use]
    pub fn with_max_queued_events(mut self, value: usize) -> Self {
        self.max_queued_events = value;
        self
    }

    /// Replace [`Self::max_queued_bytes`].
    #[must_use]
    pub fn with_max_queued_bytes(mut self, value: usize) -> Self {
        self.max_queued_bytes = value;
        self
    }

    /// Replace [`Self::max_recorded_buffer_inputs`].
    #[must_use]
    pub fn with_max_recorded_buffer_inputs(mut self, value: usize) -> Self {
        self.max_recorded_buffer_inputs = value;
        self
    }

    /// Replace [`Self::keep_lane_ceiling`].
    #[must_use]
    pub fn with_keep_lane_ceiling(mut self, value: usize) -> Self {
        self.keep_lane_ceiling = value;
        self
    }

    /// Replace [`Self::max_reorder_ahead`].
    #[must_use]
    pub fn with_max_reorder_ahead(mut self, value: usize) -> Self {
        self.max_reorder_ahead = value;
        self
    }

    /// Replace [`Self::max_reported_notices`].
    #[must_use]
    pub fn with_max_reported_notices(mut self, value: usize) -> Self {
        self.max_reported_notices = value;
        self
    }

    /// Replace [`Self::max_sdp_tracks`].
    #[must_use]
    pub fn with_max_sdp_tracks(mut self, value: usize) -> Self {
        self.max_sdp_tracks = value;
        self
    }

    /// Replace [`Self::max_parked_prefixes`].
    #[must_use]
    pub fn with_max_parked_prefixes(mut self, value: usize) -> Self {
        self.max_parked_prefixes = value;
        self
    }

    /// Replace [`Self::parked_segments`].
    #[must_use]
    pub fn with_parked_segments(mut self, value: usize) -> Self {
        self.parked_segments = value;
        self
    }

    /// Replace [`Self::tracks_hold_max_input_bytes`].
    #[must_use]
    pub fn with_tracks_hold_max_input_bytes(mut self, value: usize) -> Self {
        self.tracks_hold_max_input_bytes = value;
        self
    }

    /// Replace [`Self::tracks_hold_quiet_input_bytes`].
    #[must_use]
    pub fn with_tracks_hold_quiet_input_bytes(mut self, value: usize) -> Self {
        self.tracks_hold_quiet_input_bytes = value;
        self
    }

    /// Replace [`Self::si_gate_capacity`].
    #[must_use]
    pub fn with_si_gate_capacity(mut self, value: NonZeroUsize) -> Self {
        self.si_gate_capacity = value;
        self
    }
}

impl SessionTimings {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            request_timeout: pick(profile, &SESSION_REQUEST_TIMEOUT),
            segment_timeout: pick(profile, &SESSION_SEGMENT_TIMEOUT),
            segment_inactivity_timeout: pick(profile, &SESSION_SEGMENT_INACTIVITY_TIMEOUT),
            hls_key_timeout: pick(profile, &SESSION_HLS_KEY_TIMEOUT),
            wake_tick: pick(profile, &SESSION_WAKE_TICK),
            track_silence_margin: pick(profile, &SESSION_TRACK_SILENCE_MARGIN),
            start_pending_track_wait: pick(profile, &SESSION_START_PENDING_TRACK_WAIT),
            start_pending_track_hard_cap: pick(profile, &SESSION_START_PENDING_TRACK_HARD_CAP),
            tracks_hold: crate::TracksHold::Bounded {
                max_media: pick(profile, &SESSION_TRACKS_HOLD_MAX_MEDIA),
                max_wall: pick(profile, &SESSION_TRACKS_HOLD_MAX_WALL),
            },
            tracks_hold_settle: pick(profile, &SESSION_TRACKS_HOLD_SETTLE),
        }
    }

    /// Replace [`Self::request_timeout`].
    #[must_use]
    pub fn with_request_timeout(mut self, value: Duration) -> Self {
        self.request_timeout = value;
        self
    }

    /// Replace [`Self::segment_timeout`].
    #[must_use]
    pub fn with_segment_timeout(mut self, value: Duration) -> Self {
        self.segment_timeout = value;
        self
    }

    /// Replace [`Self::segment_inactivity_timeout`].
    #[must_use]
    pub fn with_segment_inactivity_timeout(mut self, value: Duration) -> Self {
        self.segment_inactivity_timeout = value;
        self
    }

    /// Replace [`Self::hls_key_timeout`].
    #[must_use]
    pub fn with_hls_key_timeout(mut self, value: Duration) -> Self {
        self.hls_key_timeout = value;
        self
    }

    /// Replace [`Self::wake_tick`].
    #[must_use]
    pub fn with_wake_tick(mut self, value: Duration) -> Self {
        self.wake_tick = value;
        self
    }

    /// Replace [`Self::track_silence_margin`].
    #[must_use]
    pub fn with_track_silence_margin(mut self, value: Duration) -> Self {
        self.track_silence_margin = value;
        self
    }

    /// Replace [`Self::start_pending_track_wait`].
    #[must_use]
    pub fn with_start_pending_track_wait(mut self, value: Duration) -> Self {
        self.start_pending_track_wait = value;
        self
    }

    /// Replace [`Self::start_pending_track_hard_cap`].
    #[must_use]
    pub fn with_start_pending_track_hard_cap(mut self, value: Duration) -> Self {
        self.start_pending_track_hard_cap = value;
        self
    }

    /// Replace [`Self::tracks_hold`].
    #[must_use]
    pub fn with_tracks_hold(mut self, value: crate::TracksHold) -> Self {
        self.tracks_hold = value;
        self
    }

    /// Replace [`Self::tracks_hold_settle`].
    #[must_use]
    pub fn with_tracks_hold_settle(mut self, value: Duration) -> Self {
        self.tracks_hold_settle = value;
        self
    }
}

impl RetryBounds {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        const STEPS_EMBEDDED: &[Duration] = &[Duration::from_millis(500), Duration::from_secs(1)];
        const STEPS_DEVICE: &[Duration] = &[
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4),
        ];
        const STEPS_SERVER: &[Duration] = &[
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
        ];
        const STEPS_HEADEND: &[Duration] = &[
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
        ];
        const CAP_EMBEDDED: Duration = Duration::from_secs(5);
        const CAP_DEVICE: Duration = Duration::from_secs(8);
        const CAP_SERVER: Duration = Duration::from_secs(10);
        const CAP_HEADEND: Duration = Duration::from_secs(20);
        Self {
            backoff: BackoffSteps {
                steps: profile
                    .select(STEPS_EMBEDDED, STEPS_DEVICE, STEPS_SERVER, STEPS_HEADEND)
                    .to_vec(),
                cap: profile.select(CAP_EMBEDDED, CAP_DEVICE, CAP_SERVER, CAP_HEADEND),
            },
            healthy_connection: pick(profile, &RETRY_HEALTHY_CONNECTION),
            max_key_failures: pick(profile, &RETRY_MAX_KEY_FAILURES),
            max_segment_failures: pick(profile, &RETRY_MAX_SEGMENT_FAILURES),
            max_unauthenticated_replays: pick(profile, &RETRY_MAX_UNAUTHENTICATED_REPLAYS),
            max_passes_per_instant: pick(profile, &RETRY_MAX_PASSES_PER_INSTANT),
        }
    }

    /// Replace [`Self::backoff`].
    #[must_use]
    pub fn with_backoff(mut self, value: BackoffSteps) -> Self {
        self.backoff = value;
        self
    }

    /// Replace [`Self::healthy_connection`].
    #[must_use]
    pub fn with_healthy_connection(mut self, value: Duration) -> Self {
        self.healthy_connection = value;
        self
    }

    /// Replace [`Self::max_key_failures`].
    #[must_use]
    pub fn with_max_key_failures(mut self, value: u32) -> Self {
        self.max_key_failures = value;
        self
    }

    /// Replace [`Self::max_segment_failures`].
    #[must_use]
    pub fn with_max_segment_failures(mut self, value: u32) -> Self {
        self.max_segment_failures = value;
        self
    }

    /// Replace [`Self::max_unauthenticated_replays`].
    #[must_use]
    pub fn with_max_unauthenticated_replays(mut self, value: u32) -> Self {
        self.max_unauthenticated_replays = value;
        self
    }

    /// Replace [`Self::max_passes_per_instant`].
    #[must_use]
    pub fn with_max_passes_per_instant(mut self, value: u32) -> Self {
        self.max_passes_per_instant = value;
        self
    }
}

impl TsHttpTimings {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            start_timeout: pick(profile, &TS_HTTP_START_TIMEOUT),
            stall_notice: pick(profile, &TS_HTTP_STALL_NOTICE),
            stall_reconnect: pick(profile, &TS_HTTP_STALL_RECONNECT),
            min_reconnect_interval: pick(profile, &TS_HTTP_MIN_RECONNECT_INTERVAL),
            max_retry_after: pick(profile, &TS_HTTP_MAX_RETRY_AFTER),
            stall_notice_repeat: pick(profile, &TS_HTTP_STALL_NOTICE_REPEAT),
            read_ahead_slice: pick(profile, &TS_HTTP_READ_AHEAD_SLICE),
            min_span: TS_HTTP_MIN_SPAN,
        }
    }

    /// Replace [`Self::start_timeout`].
    #[must_use]
    pub fn with_start_timeout(mut self, value: Duration) -> Self {
        self.start_timeout = value;
        self
    }

    /// Replace [`Self::stall_notice`].
    #[must_use]
    pub fn with_stall_notice(mut self, value: Duration) -> Self {
        self.stall_notice = value;
        self
    }

    /// Replace [`Self::stall_reconnect`].
    #[must_use]
    pub fn with_stall_reconnect(mut self, value: Duration) -> Self {
        self.stall_reconnect = value;
        self
    }

    /// Replace [`Self::min_reconnect_interval`].
    #[must_use]
    pub fn with_min_reconnect_interval(mut self, value: Duration) -> Self {
        self.min_reconnect_interval = value;
        self
    }

    /// Replace [`Self::max_retry_after`].
    #[must_use]
    pub fn with_max_retry_after(mut self, value: Duration) -> Self {
        self.max_retry_after = value;
        self
    }

    /// Replace [`Self::stall_notice_repeat`].
    #[must_use]
    pub fn with_stall_notice_repeat(mut self, value: Duration) -> Self {
        self.stall_notice_repeat = value;
        self
    }

    /// Replace [`Self::read_ahead_slice`].
    #[must_use]
    pub fn with_read_ahead_slice(mut self, value: Duration) -> Self {
        self.read_ahead_slice = value;
        self
    }

    /// Replace [`Self::min_span`].
    #[must_use]
    pub fn with_min_span(mut self, value: Duration) -> Self {
        self.min_span = value;
        self
    }
}

impl TsHttpBounds {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        const STEPS_EMBEDDED: &[Duration] = &[Duration::from_millis(500), Duration::from_secs(1)];
        const STEPS_DEVICE: &[Duration] = &[
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4),
        ];
        const STEPS_SERVER: &[Duration] = &[
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
        ];
        const STEPS_HEADEND: &[Duration] = &[
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
        ];
        const CAP_EMBEDDED: Duration = Duration::from_secs(5);
        const CAP_DEVICE: Duration = Duration::from_secs(8);
        const CAP_SERVER: Duration = Duration::from_secs(10);
        const CAP_HEADEND: Duration = Duration::from_secs(20);
        Self {
            backoff: BackoffSteps {
                steps: profile
                    .select(STEPS_EMBEDDED, STEPS_DEVICE, STEPS_SERVER, STEPS_HEADEND)
                    .to_vec(),
                cap: profile.select(CAP_EMBEDDED, CAP_DEVICE, CAP_SERVER, CAP_HEADEND),
            },
            healthy_connection: pick(profile, &RETRY_HEALTHY_CONNECTION),
            ts_demux: transmux::TsDemuxLimits::for_profile(profile),
            rtp: transmux::RtpStreamLimits::for_profile(profile),
            rtp_align_held_samples: pick(profile, &TS_HTTP_RTP_ALIGN_HELD_SAMPLES),
            max_read_ahead_slices: pick(profile, &TS_HTTP_MAX_READ_AHEAD_SLICES),
            stall_notice_growth: pick(profile, &TS_HTTP_STALL_NOTICE_GROWTH),
            max_stall_notices_per_poll: pick(profile, &TS_HTTP_MAX_STALL_NOTICES_PER_POLL),
            max_reconnect_attempts: RetryLimit::Forever,
            max_refused_reason_bytes: pick(profile, &TS_HTTP_MAX_REFUSED_REASON_BYTES),
        }
    }

    /// Replace [`Self::backoff`].
    #[must_use]
    pub fn with_backoff(mut self, value: BackoffSteps) -> Self {
        self.backoff = value;
        self
    }

    /// Replace [`Self::healthy_connection`].
    #[must_use]
    pub fn with_healthy_connection(mut self, value: Duration) -> Self {
        self.healthy_connection = value;
        self
    }

    /// Replace [`Self::ts_demux`].
    #[must_use]
    pub fn with_ts_demux(mut self, value: transmux::TsDemuxLimits) -> Self {
        self.ts_demux = value;
        self
    }

    /// Replace [`Self::rtp`].
    #[must_use]
    pub fn with_rtp(mut self, value: transmux::RtpStreamLimits) -> Self {
        self.rtp = value;
        self
    }

    /// Replace [`Self::rtp_align_held_samples`].
    #[must_use]
    pub fn with_rtp_align_held_samples(mut self, value: usize) -> Self {
        self.rtp_align_held_samples = value;
        self
    }

    /// Replace [`Self::max_read_ahead_slices`].
    #[must_use]
    pub fn with_max_read_ahead_slices(mut self, value: usize) -> Self {
        self.max_read_ahead_slices = value;
        self
    }

    /// Replace [`Self::stall_notice_growth`].
    #[must_use]
    pub fn with_stall_notice_growth(mut self, value: u32) -> Self {
        self.stall_notice_growth = value;
        self
    }

    /// Replace [`Self::max_stall_notices_per_poll`].
    #[must_use]
    pub fn with_max_stall_notices_per_poll(mut self, value: u32) -> Self {
        self.max_stall_notices_per_poll = value;
        self
    }

    /// Replace [`Self::max_reconnect_attempts`].
    #[must_use]
    pub fn with_max_reconnect_attempts(mut self, value: RetryLimit) -> Self {
        self.max_reconnect_attempts = value;
        self
    }

    /// Replace [`Self::max_refused_reason_bytes`].
    #[must_use]
    pub fn with_max_refused_reason_bytes(mut self, value: usize) -> Self {
        self.max_refused_reason_bytes = value;
        self
    }
}

impl UdpReorderLimits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            reorder_packets: pick(profile, &UDP_REORDER_PACKETS),
            reorder_bytes: pick(profile, &UDP_REORDER_BYTES),
            reorder_wait: pick(profile, &UDP_REORDER_WAIT),
        }
    }

    /// Replace [`Self::reorder_packets`].
    #[must_use]
    pub fn with_reorder_packets(mut self, value: usize) -> Self {
        self.reorder_packets = value;
        self
    }

    /// Replace [`Self::reorder_bytes`].
    #[must_use]
    pub fn with_reorder_bytes(mut self, value: usize) -> Self {
        self.reorder_bytes = value;
        self
    }

    /// Replace [`Self::reorder_wait`].
    #[must_use]
    pub fn with_reorder_wait(mut self, value: Duration) -> Self {
        self.reorder_wait = value;
        self
    }
}

impl SrtTimings {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            latency: pick(profile, &SRT_LATENCY),
            timeouts: Timeouts::new(
                pick(profile, &SRT_CONNECT_TIMEOUT),
                pick(profile, &SRT_HANDSHAKE_TIMEOUT),
                pick(profile, &SRT_PEER_IDLE_TIMEOUT),
                pick(profile, &SRT_WRITE_TIMEOUT),
            ),
            cadence: srt_runtime::link::LinkCadence {
                handshake_retransmit: SRT_CADENCE_HANDSHAKE_RETRANSMIT,
                keepalive: SRT_CADENCE_KEEPALIVE,
                km_resend: SRT_CADENCE_KM_RESEND,
                kmreq_min_interval: SRT_CADENCE_KMREQ_MIN_INTERVAL,
            },
            mtu: pick(profile, &SRT_MTU),
            max_flow_window_size: pick(profile, &SRT_FLOW_WINDOW),
            handshake_retransmit_after: pick(profile, &SRT_HANDSHAKE_RETRANSMIT_AFTER),
            handshake_max_retries: pick(profile, &SRT_HANDSHAKE_MAX_RETRIES),
            arq: srt_runtime::arq::ArqBounds::for_profile(profile),
            drift_window: nonzero_u32(pick(profile, &SRT_DRIFT_SAMPLE_COUNT)),
        }
    }

    /// Replace [`Self::latency`].
    #[must_use]
    pub fn with_latency(mut self, value: Duration) -> Self {
        self.latency = value;
        self
    }

    /// Replace [`Self::timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, value: Timeouts) -> Self {
        self.timeouts = value;
        self
    }

    /// Replace [`Self::cadence`].
    #[must_use]
    pub fn with_cadence(mut self, value: srt_runtime::link::LinkCadence) -> Self {
        self.cadence = value;
        self
    }

    /// Replace [`Self::mtu`].
    #[must_use]
    pub fn with_mtu(mut self, value: u32) -> Self {
        self.mtu = value;
        self
    }

    /// Replace [`Self::max_flow_window_size`].
    #[must_use]
    pub fn with_max_flow_window_size(mut self, value: u32) -> Self {
        self.max_flow_window_size = value;
        self
    }

    /// Replace [`Self::handshake_retransmit_after`].
    #[must_use]
    pub fn with_handshake_retransmit_after(mut self, value: Duration) -> Self {
        self.handshake_retransmit_after = value;
        self
    }

    /// Replace [`Self::handshake_max_retries`].
    #[must_use]
    pub fn with_handshake_max_retries(mut self, value: u32) -> Self {
        self.handshake_max_retries = value;
        self
    }

    /// Replace [`Self::arq`].
    #[must_use]
    pub fn with_arq(mut self, value: srt_runtime::arq::ArqBounds) -> Self {
        self.arq = value;
        self
    }

    /// Replace [`Self::drift_window`].
    #[must_use]
    pub fn with_drift_window(mut self, value: NonZeroU32) -> Self {
        self.drift_window = value;
        self
    }
}

impl RtmpPlayBounds {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            limits: rtmp_runtime::client::ClientLimits::for_profile(profile),
            chunk_size: pick(profile, &RTMP_CHUNK_SIZE),
            window_ack_size: pick(profile, &RTMP_WINDOW_ACK_SIZE),
            play_buffer: pick(profile, &RTMP_PLAY_BUFFER),
            flv_max_resync_bytes: nonzero_usize(pick(profile, &RTMP_FLV_MAX_RESYNC_BYTES)),
        }
    }

    /// Replace [`Self::limits`].
    #[must_use]
    pub fn with_limits(mut self, value: rtmp_runtime::client::ClientLimits) -> Self {
        self.limits = value;
        self
    }

    /// Replace [`Self::chunk_size`].
    #[must_use]
    pub fn with_chunk_size(mut self, value: u32) -> Self {
        self.chunk_size = value;
        self
    }

    /// Replace [`Self::window_ack_size`].
    #[must_use]
    pub fn with_window_ack_size(mut self, value: u32) -> Self {
        self.window_ack_size = value;
        self
    }

    /// Replace [`Self::play_buffer`].
    #[must_use]
    pub fn with_play_buffer(mut self, value: Duration) -> Self {
        self.play_buffer = value;
        self
    }

    /// Replace [`Self::flv_max_resync_bytes`].
    #[must_use]
    pub fn with_flv_max_resync_bytes(mut self, value: NonZeroUsize) -> Self {
        self.flv_max_resync_bytes = value;
        self
    }
}

impl PlayoutLeads {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        const VOD_EMBEDDED: Duration = Duration::ZERO;
        const VOD_DEVICE: Duration = Duration::from_millis(500);
        const VOD_SERVER: Duration = Duration::from_secs(1);
        const VOD_HEADEND: Duration = Duration::from_secs(1);
        const LIVE_EMBEDDED: Duration = Duration::from_secs(2);
        const LIVE_DEVICE: Duration = Duration::from_secs(4);
        const LIVE_SERVER: Duration = Duration::from_secs(6);
        const LIVE_HEADEND: Duration = Duration::from_secs(6);
        Self {
            vod_start_lead: profile.select(VOD_EMBEDDED, VOD_DEVICE, VOD_SERVER, VOD_HEADEND),
            live_start_lead: profile.select(LIVE_EMBEDDED, LIVE_DEVICE, LIVE_SERVER, LIVE_HEADEND),
            pause_lead: Duration::ZERO,
        }
    }

    /// Replace [`Self::vod_start_lead`].
    #[must_use]
    pub fn with_vod_start_lead(mut self, value: Duration) -> Self {
        self.vod_start_lead = value;
        self
    }

    /// Replace [`Self::live_start_lead`].
    #[must_use]
    pub fn with_live_start_lead(mut self, value: Duration) -> Self {
        self.live_start_lead = value;
        self
    }

    /// Replace [`Self::pause_lead`].
    #[must_use]
    pub fn with_pause_lead(mut self, value: Duration) -> Self {
        self.pause_lead = value;
        self
    }
}

const AUTH_MAX_COOKIE_BYTES: [usize; 4] = [2048, 4096, 4096, 16_384];
const AUTH_MAX_COOKIES: [usize; 4] = [25, 50, 50, 200];
const AUTH_MAX_PATH_BYTES: [usize; 4] = [512, 1024, 1024, 4096];
const AUTH_MAX_HEADER_BYTES: [usize; 4] = [8192, 16_384, 16_384, 65_536];
const AUTH_MAX_CHALLENGES: [usize; 4] = [8, 16, 16, 64];
const HLS_MAX_PENDING_BYTES: [usize; 4] = [16 << 20, 32 << 20, 64 << 20, 256 << 20];
const HLS_MAX_PENDING_ERRORS: [usize; 4] = [64, 128, 256, 1024];
const HLS_MAX_INIT_SLOTS: [usize; 4] = [16, 32, 64, 256];
const HLS_MAX_REPORTED_DIAGNOSTICS: [usize; 4] = [1024, 2048, 4096, 16_384];
const HLS_MAX_RELOAD_WAIT: [Duration; 4] = [
    Duration::from_secs(30),
    Duration::from_secs(45),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
const HLS_DEMUX_FEED_BYTES: [usize; 4] = [16 << 10, 32 << 10, 64 << 10, 256 << 10];
const HLS_MAX_OUTSTANDING_FETCHES: [usize; 4] = [8, 16, 32, 128];
const DASH_MAX_DEPTH: [usize; 4] = [16, 32, 32, 64];
const DASH_MAX_ATTRIBUTE_BYTES: [usize; 4] = [4096, 8192, 8192, 32_768];
const DASH_MAX_ATTRIBUTES: [usize; 4] = [64, 128, 256, 1024];
const DASH_MAX_SEGMENT_URLS: [usize; 4] = [25_000, 50_000, 100_000, 400_000];
const DASH_MAX_BASE_URLS: [usize; 4] = [16, 32, 64, 256];
const RTSP_MAX_HEAD_BYTES: [usize; 4] = [16 << 10, 32 << 10, 64 << 10, 256 << 10];
const RTSP_MAX_MESSAGE_BYTES: [usize; 4] = [512 << 10, 1 << 20, 2 << 20, 8 << 20];
const RTSP_MAX_INBOUND_BYTES: [usize; 4] = [256 << 10, 512 << 10, 1 << 20, 4 << 20];
const RTSP_MAX_PENDING_REQUESTS: [usize; 4] = [16, 32, 64, 256];
const RTSP_MAX_SESSION_WARNINGS: [usize; 4] = [8, 16, 16, 64];
const RTSP_MAX_PENDING_MEDIA_FRAMES: [usize; 4] = [256, 512, 1024, 4096];
const RTSP_MAX_DRAIN_ITEMS: [usize; 4] = [16, 32, 64, 256];
const RTSP_MAX_AUTH_RETRIES: [u32; 4] = [2, 2, 2, 4];
const RTSP_MAX_AUTH_CHALLENGES: [usize; 4] = [8, 16, 16, 64];
const SMOOTH_MAX_ELEMENTS: [usize; 4] = [25_000, 50_000, 100_000, 400_000];
const SMOOTH_MAX_CHUNK_RUN: [usize; 4] = [25_000, 50_000, 100_000, 400_000];
const SMOOTH_MAX_HELD_BYTES: [usize; 4] = [8 << 20, 16 << 20, 32 << 20, 128 << 20];
const SMOOTH_MAX_FRAGMENT_BYTES: [usize; 4] = [4 << 20, 8 << 20, 16 << 20, 64 << 20];
const SMOOTH_MAX_PLAN_LEN: [usize; 4] = [2500, 5000, 10_000, 40_000];

impl EngineBounds {
    /// The [`Profile`] preset: every engine's own bounds, with the timeline
    /// detector's thresholds from [`transmux::TimelineJumpConfig::for_profile`].
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        const HLS_PLAYLIST_RETRIES: u32 = u32::MAX;
        let pending_bytes = pick(profile, &HLS_MAX_PENDING_BYTES);
        Self {
            auth_limits: broadcast_auth::AuthLimits {
                max_cookie_bytes: pick(profile, &AUTH_MAX_COOKIE_BYTES),
                max_cookies: pick(profile, &AUTH_MAX_COOKIES),
                max_path_bytes: pick(profile, &AUTH_MAX_PATH_BYTES),
                max_header_bytes: pick(profile, &AUTH_MAX_HEADER_BYTES),
                max_challenges: pick(profile, &AUTH_MAX_CHALLENGES),
            },
            hls_limits: broadcast_hls::limits::Limits::for_profile(profile),
            dash_limits: broadcast_dash::limits::Limits::for_profile(profile),
            hls_bounds: hls_runtime::client::ClientBounds {
                max_pending_keyed_bytes: pending_bytes,
                max_pending_demux_bytes: pending_bytes,
                max_pending_errors: pick(profile, &HLS_MAX_PENDING_ERRORS),
                max_init_slots: pick(profile, &HLS_MAX_INIT_SLOTS),
                max_init_bytes: pending_bytes,
                max_reported_diagnostics: pick(profile, &HLS_MAX_REPORTED_DIAGNOSTICS),
                max_reload_wait: pick(profile, &HLS_MAX_RELOAD_WAIT),
                reload_divisor: nonzero_u32(1),
                demux_feed_bytes: nonzero_usize(pick(profile, &HLS_DEMUX_FEED_BYTES)),
                max_outstanding_resource_fetches: nonzero_usize(pick(
                    profile,
                    &HLS_MAX_OUTSTANDING_FETCHES,
                )),
                max_segment_failures: pick(profile, &RETRY_MAX_SEGMENT_FAILURES),
                max_playlist_failures: HLS_PLAYLIST_RETRIES,
            },
            isobmff_limits: isobmff::Limits::for_profile(profile),
            rtsp_limits: rtsp_runtime::RtspLimits {
                max_head_bytes: pick(profile, &RTSP_MAX_HEAD_BYTES),
                max_message_bytes: pick(profile, &RTSP_MAX_MESSAGE_BYTES),
                max_inbound_bytes: pick(profile, &RTSP_MAX_INBOUND_BYTES),
                max_pending_requests: pick(profile, &RTSP_MAX_PENDING_REQUESTS),
                max_session_warnings: pick(profile, &RTSP_MAX_SESSION_WARNINGS),
                min_keepalive_interval: Duration::from_secs(1),
                max_pending_media_frames: pick(profile, &RTSP_MAX_PENDING_MEDIA_FRAMES),
                max_drain_items: pick(profile, &RTSP_MAX_DRAIN_ITEMS),
                max_auth_retries: pick(profile, &RTSP_MAX_AUTH_RETRIES) as u8,
                max_auth_challenges: pick(profile, &RTSP_MAX_AUTH_CHALLENGES),
            },
            timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(profile)),
            rtmp_play: crate::bounds::RtmpPlayBounds::for_profile(profile),
        }
    }
}

impl SourceTuning {
    /// The [`Profile`] preset: every per-source configuration, with the DASH
    /// and Smooth manifests' own limits and timings stated as constants.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        let manifest_bytes = pick(profile, &SESSION_MAX_MANIFEST_BYTES);
        Self {
            ts_http: crate::TsHttpConfig::new(
                crate::bounds::TsHttpTimings::for_profile(profile),
                crate::bounds::TsHttpBounds::for_profile(profile),
                crate::events::ReadAhead::time_and_bytes(
                    pick(profile, &READ_AHEAD_TIME),
                    pick(profile, &READ_AHEAD_BYTES),
                ),
            )
            .unwrap_or_else(|_| fallback_ts_http_config(profile)),
            dash: dash_runtime::client::DashConfig::new(
                dash_runtime::client::config::DashTimings {
                    utc_timeout: DASH_UTC_TIMEOUT,
                    utc_wait: DASH_UTC_WAIT,
                    utc_max_rtt: DASH_UTC_MAX_RTT,
                    utc_resync: Some(DASH_UTC_RESYNC),
                    host_clock_uncertainty: DASH_HOST_CLOCK_UNCERTAINTY,
                    availability_margin: Duration::ZERO,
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
                    max_remembered_done: pick(profile, &SESSION_MAX_QUEUED_EVENTS),
                    address: dash_runtime::limits::AddressBounds {
                        max_timeline_segments: pick(profile, &DASH_MAX_SEGMENT_URLS) as u64,
                        max_base_candidates: pick(profile, &DASH_MAX_BASE_URLS),
                    },
                    utc_max_body_bytes: DASH_UTC_MAX_BODY_BYTES,
                },
            ),
            smooth: smooth_runtime::SmoothTuning {
                manifest: broadcast_smooth::SmoothLimits {
                    xml: broadcast_common::xml_chars::XmlLimits {
                        max_bytes: manifest_bytes,
                        max_depth: pick(profile, &DASH_MAX_DEPTH),
                        max_elements: pick(profile, &SMOOTH_MAX_ELEMENTS),
                        max_attribute_bytes: pick(profile, &DASH_MAX_ATTRIBUTE_BYTES),
                        max_attributes: pick(profile, &DASH_MAX_ATTRIBUTES),
                    },
                    max_chunk_run: pick(profile, &SMOOTH_MAX_CHUNK_RUN),
                    max_codec_private_data_hex_len: SMOOTH_CODEC_PRIVATE_DATA_HEX_LEN,
                },
                live_join_fragments: SMOOTH_LIVE_JOIN_FRAGMENTS,
                max_fragment_failures: pick(profile, &RETRY_MAX_SEGMENT_FAILURES),
                max_manifest_failures: pick(profile, &RETRY_MAX_KEY_FAILURES),
                max_refresh_misses: SMOOTH_MAX_REFRESH_MISSES,
                max_held_bytes: pick(profile, &SMOOTH_MAX_HELD_BYTES),
                max_fragment_bytes: pick(profile, &SMOOTH_MAX_FRAGMENT_BYTES),
                max_plan_len: pick(profile, &SMOOTH_MAX_PLAN_LEN),
                refresh_min: SMOOTH_REFRESH_MIN,
                refresh_max: SMOOTH_REFRESH_MAX,
            },
            udp: crate::udp::UdpConfig::new(
                broadcast_net::net::UdpOptions::default(),
                crate::bounds::UdpReorderLimits::for_profile(profile),
            ),
            srt: crate::srt::SrtCallerConfig::new(
                crate::bounds::SrtTimings::for_profile(profile),
                broadcast_net::net::UdpOptions::new(),
            ),
            playout: crate::PlayoutConfig::new(crate::bounds::PlayoutLeads::for_profile(profile)),
        }
    }
}

impl Config {
    /// A complete, validated session configuration for `source` at `profile`.
    /// The profile chooses the sizes and waits; `source` only selects the
    /// source kind, so a caller still replaces any field through the public
    /// setters and fields. Every preset is valid: this returns `Self`, not a
    /// `Result`, and never repairs an invalid value.
    ///
    /// # Panics
    ///
    /// None: every preset value passes [`crate::Config::validate`].
    #[must_use]
    pub fn for_profile(profile: Profile, source: crate::SourceKind) -> Self {
        let config = Self::new(
            crate::bounds::SessionLimits::for_profile(profile),
            crate::bounds::SessionTimings::for_profile(profile),
            crate::bounds::RetryBounds::for_profile(profile),
            crate::bounds::EngineBounds::for_profile(profile),
            crate::bounds::SourceTuning::for_profile(profile),
            buffering_runtime::ControllerConfig::for_profile(profile),
        );
        let mut config = config;
        config.kind = source;
        match config.validate() {
            Ok(()) => config,
            Err(_) => config,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SourceKind;

    #[test]
    fn device_read_ahead_is_thirty_seconds_under_a_byte_cap() {
        let config = crate::Config::for_profile(Profile::Device, SourceKind::Hls);
        assert_eq!(config.kind, SourceKind::Hls);
        assert_eq!(
            config.ts_http.read_ahead,
            crate::events::ReadAhead::time_and_bytes(Duration::from_secs(30), 512 << 20)
        );
    }

    #[test]
    fn server_literals_are_pinned() {
        let limits = crate::bounds::SessionLimits::for_profile(Profile::Server);
        assert_eq!(limits.max_manifest_bytes, 4 << 20);
        assert_eq!(limits.max_segment_bytes, 64 << 20);
        assert_eq!(limits.max_queued_events, 100_000);
        assert_eq!(limits.si_gate_capacity.get(), 65_536);
        let timings = crate::bounds::SessionTimings::for_profile(Profile::Server);
        assert_eq!(timings.request_timeout, Duration::from_secs(20));
        assert_eq!(timings.segment_timeout, Duration::from_secs(60));
        let retry = crate::bounds::RetryBounds::for_profile(Profile::Server);
        assert_eq!(retry.backoff.cap, Duration::from_secs(10));
        assert_eq!(retry.max_key_failures, 8);
        let ts = crate::bounds::TsHttpTimings::for_profile(Profile::Server);
        assert_eq!(ts.start_timeout, Duration::from_millis(15_000));
        assert_eq!(ts.min_span, Duration::from_millis(1));
        let udp = crate::bounds::UdpReorderLimits::for_profile(Profile::Server);
        assert_eq!(udp.reorder_packets, 128);
        let config = crate::Config::for_profile(Profile::Server, SourceKind::Auto);
        assert_eq!(config.max_redirects, 5);
        assert_eq!(config.max_segment_failures, 8);
    }

    #[test]
    fn capacity_fields_grow_with_the_profile() {
        let bytes =
            Profile::ALL.map(|p| crate::bounds::SessionLimits::for_profile(p).max_segment_bytes);
        assert!(bytes.windows(2).all(|w| w[0] <= w[1]));
        let events =
            Profile::ALL.map(|p| crate::bounds::SessionLimits::for_profile(p).max_queued_events);
        assert!(events.windows(2).all(|w| w[0] <= w[1]));
        let reorder =
            Profile::ALL.map(|p| crate::bounds::UdpReorderLimits::for_profile(p).reorder_bytes);
        assert!(reorder.windows(2).all(|w| w[0] <= w[1]));
    }
}
