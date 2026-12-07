use core::time::Duration;

use broadcast_client::TsHttpConfig;
use broadcast_client::events::ReadAhead;
use broadcast_client::srt::SrtCallerConfig;
use broadcast_client::udp::UdpConfig;
use broadcast_client::{Config, PlayoutConfig};
use broadcast_net::backoff::BackoffSteps;
use broadcast_net::timeouts::Timeouts;
use dash_runtime::client::config::DashConfig;
use transmux::{RtpStreamLimits, TsDemuxLimits};

const FLV_MAX_RESYNC_BYTES: core::num::NonZeroUsize = match core::num::NonZeroUsize::new(1 << 20) {
    Some(bytes) => bytes,
    None => core::num::NonZeroUsize::MIN,
};

pub const DEFAULT_READ_AHEAD_SLICE: Duration = Duration::from_millis(100);
pub const DEFAULT_MAX_READ_AHEAD_SLICES: usize = 4096;
pub const DEFAULT_TRACK_SILENCE_MARGIN: Duration = Duration::from_millis(500);
pub const DEFAULT_MAX_PARKED_PREFIXES: usize = 8;
pub const DEFAULT_PARKED_SEGMENTS: usize = 2;

/// Default maximum accepted manifest (playlist) body size.
pub const DEFAULT_MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum redirects a single request may follow.
pub const DEFAULT_MAX_REDIRECTS: u32 = 5;
/// Default maximum accepted HLS media resource body size.
pub const DEFAULT_MAX_SEGMENT_BYTES: usize = 64 * 1024 * 1024;
/// Default per-request timeout for manifests (playlists).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Default per-request timeout for HLS media resources.
pub const DEFAULT_SEGMENT_TIMEOUT: Duration = Duration::from_secs(60);
/// Default inactivity timeout of a media-class request, see
/// `config`. One 6 s target duration (the longest Apple
/// recommends) plus the first-byte wait of a just-in-time packaging origin stays under it, while
/// it is a sixth of `DEFAULT_SEGMENT_TIMEOUT` and half of `DEFAULT_REQUEST_TIMEOUT`, so
/// a stalled transfer is recovered long before the whole-request deadline.
pub const DEFAULT_SEGMENT_INACTIVITY_TIMEOUT: Duration = Duration::from_secs(10);
/// Default per-request timeout for HLS key requests.
pub const DEFAULT_HLS_KEY_TIMEOUT: Duration = Duration::from_secs(20);
/// Default maximum accepted HLS key response body size.
pub const DEFAULT_MAX_KEY_BYTES: usize = 4096;

pub const HLS_PENDING_BYTES: usize = 64 * 1024 * 1024;
pub const HLS_PENDING_ERRORS: usize = 256;
pub const HLS_INIT_SLOTS: usize = 64;
pub const HLS_REPORTED_DIAGNOSTICS: usize = 4096;
pub const HLS_RELOAD_WAIT: Duration = Duration::from_secs(60);
pub const HLS_DEMUX_FEED_BYTES: usize = 64 * 1024;
/// Part/Segment fetches an HLS client has handed out and not yet had answered.
pub const HLS_MAX_OUTSTANDING_FETCHES: usize = 32;

/// The `hls-runtime` bounds `config` carries (the values the engine fixed before they
/// became the caller's).
pub const DEFAULT_HLS_BOUNDS: hls_runtime::client::ClientBounds =
    hls_runtime::client::ClientBounds {
        max_pending_keyed_bytes: HLS_PENDING_BYTES,
        max_pending_demux_bytes: HLS_PENDING_BYTES,
        max_pending_errors: HLS_PENDING_ERRORS,
        max_init_slots: HLS_INIT_SLOTS,
        max_init_bytes: HLS_PENDING_BYTES,
        max_reported_diagnostics: HLS_REPORTED_DIAGNOSTICS,
        max_reload_wait: HLS_RELOAD_WAIT,
        reload_divisor: core::num::NonZeroU32::MIN.saturating_add(1),
        demux_feed_bytes: core::num::NonZeroUsize::MIN.saturating_add(HLS_DEMUX_FEED_BYTES - 1),
        max_outstanding_resource_fetches: core::num::NonZeroUsize::MIN
            .saturating_add(HLS_MAX_OUTSTANDING_FETCHES - 1),
        max_segment_failures: 8,
        max_playlist_failures: broadcast_net::backoff::RetryLimit::Forever,
    };
/// The ISO BMFF reader caps `config` carries for fMP4 init and segment bodies.
pub const DEFAULT_ISOBMFF_LIMITS: isobmff::Limits = isobmff::Limits {
    max_depth: 16,
    max_moov_bytes: 256 << 20,
    max_samples_per_track: 50_000_000,
    max_sample_bytes: 64 << 20,
    max_fragment_bytes: 64 << 20,
    max_metadata_item_bytes: 16 << 20,
    max_items: u32::MAX,
    max_properties: u32::MAX,
    max_references: u32::MAX,
    max_fragment_samples: u64::MAX,
    max_item_ranges: u64::MAX,
    max_zero_width_trun_samples: 1 << 20,
    max_remembered_indexes: 16,
    max_carried_box_bytes: 0,
    max_resync_scan_bytes: u64::MAX,
    max_mdat_ranges_per_fragment: 1 << 16,
    max_top_level_boxes: 1 << 20,
};
/// The Smooth engine settings `config` carries.
pub fn smooth_tuning() -> smooth_runtime::SmoothTuning {
    smooth_runtime::SmoothTuning {
        manifest: broadcast_smooth::SmoothLimits {
            xml: broadcast_common::xml_chars::XmlLimits {
                max_bytes: 4 << 20,
                max_depth: 32,
                max_elements: 100_000,
                max_attribute_bytes: 128 * 1024,
                max_attributes: 256,
            },
            max_chunk_run: 100_000,
            max_codec_private_data_hex_len: 65_536,
        },
        live_join_fragments: 2,
        max_fragment_failures: 5,
        max_manifest_failures: 5,
        max_refresh_misses: 5,
        max_held_bytes: 32 << 20,
        max_fragment_bytes: 16 << 20,
        max_plan_len: 10_000,
        refresh_min: Duration::from_millis(500),
        refresh_max: Duration::from_secs(5),
    }
}

/// The DASH engine settings `config` carries.
pub fn dash_config() -> DashConfig {
    DashConfig::new(
        dash_runtime::client::config::DashTimings {
            utc_timeout: Duration::from_secs(2),
            utc_wait: Duration::from_secs(5),
            utc_max_rtt: Duration::from_secs(2),
            utc_resync: Some(Duration::from_secs(600)),
            host_clock_uncertainty: Duration::from_millis(500),
            availability_margin: Duration::ZERO,
            early_retry: Duration::from_millis(250),
            early_retry_cap: Duration::from_secs(1),
            early_grace: Duration::from_secs(1),
            min_mpd_refresh: Duration::from_secs(1),
            missing_tail_max: Duration::from_millis(50),
            forced_resync_min_gap: Duration::from_secs(30),
            http_ntp_resolution: Duration::from_millis(1),
        },
        dash_runtime::client::config::DashBounds {
            rotate_after_failures: 2,
            max_remembered_done: 4096,
            address: dash_runtime::limits::AddressBounds {
                max_timeline_segments: 1_000_000,
                max_base_candidates: 64,
            },
            utc_max_body_bytes: 4096,
        },
    )
}
/// The RTSP session bounds `config` carries.
pub const DEFAULT_RTSP_LIMITS: rtsp_runtime::RtspLimits = rtsp_runtime::RtspLimits {
    max_head_bytes: 64 * 1024,
    max_message_bytes: 2 * 1024 * 1024,
    max_inbound_bytes: 1024 * 1024,
    max_pending_requests: 64,
    max_session_warnings: 16,
    min_keepalive_interval: Duration::from_secs(1),
    max_pending_media_frames: 1024,
    max_drain_items: 64,
    max_auth_retries: 2,
    max_auth_challenges: 16,
};
/// The `config` `config` carries.
pub const DEFAULT_KEEP_LANE_CEILING: usize = 1024;
/// The `config` `config` carries.
pub const DEFAULT_WAKE_TICK: Duration = Duration::from_secs(1);
/// The `config` `config` carries.
pub const DEFAULT_MAX_UNAUTHENTICATED_REPLAYS: u32 = 2;
/// The `config` `config` carries.
pub const DEFAULT_MAX_PASSES_PER_INSTANT: u32 = 8;
/// The most media sections of one SDP `config` plays.
pub const DEFAULT_MAX_SDP_TRACKS: usize = 16;
/// Default number of consecutive key/decrypt failures before the session gives up.
pub const DEFAULT_MAX_KEY_FAILURES: u32 = 8;
/// Default number of consecutive failures of one HLS segment before it is given up on, see
/// `config`.
pub const DEFAULT_MAX_SEGMENT_FAILURES: u32 = 8;
/// Default HLS retry backoff schedule, per attempt.
pub const DEFAULT_BACKOFF_STEPS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// Default HLS retry backoff once the schedule is exhausted.
pub const DEFAULT_BACKOFF_CAP: Duration = Duration::from_secs(10);
/// Default healthy-connection span, see `config`: half a minute, long
/// enough that a peer connecting and dropping a second later keeps climbing its retry series.
pub const DEFAULT_HEALTHY_CONNECTION: Duration = Duration::from_secs(30);
/// Default cap on simultaneously outstanding HLS segment and part requests, see
/// `config`.
pub const DEFAULT_MAX_INFLIGHT_SEGMENTS: usize = 4;
/// Default cap on input bytes the initial-tracks hold may buffer, see
/// `config`.
pub const DEFAULT_TRACKS_HOLD_MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
/// Default cap on media time the initial-tracks hold may buffer, see
/// `config`.
pub const DEFAULT_TRACKS_HOLD_MAX_MEDIA: Duration = Duration::from_secs(1);
/// Default cap on session-clock time the initial-tracks hold may last, see
/// `config`.
pub const DEFAULT_TRACKS_HOLD_MAX_WALL: Duration = Duration::from_secs(1);
/// Default input bytes without a stream resolving after which the initial-tracks hold gives up,
/// see `config`.
pub const DEFAULT_TRACKS_HOLD_QUIET_INPUT_BYTES: usize = 512 * 1024;
/// Default longest a live TS `Start` waits, after the first media, for a PMT-declared audio or
/// video stream that has no track yet, see `config`.
/// A live mux sends audio up to about a second behind video and the audio codec config resolves
/// only with its first frame: the zenith-tv trace (hold released on the wall backstop, audio
/// announced about 1.3 s after the first media) started on video alone and paused 100 ms later.
/// Measured resolution gaps on the committed captures are 0.16 s to 0.48 s of media, so 1.5 s
/// covers a skew three times the worst measured and is shorter than the 1.8 s default start
/// lead, which a declared but never delivering audio PID waits out anyway.
pub const DEFAULT_START_PENDING_TRACK_WAIT: Duration = Duration::from_millis(1_500);
/// Default cap on the wait above, see
/// `config`.
pub const DEFAULT_START_PENDING_TRACK_HARD_CAP: Duration = Duration::from_secs(4);

/// The `config` `config` carries.
pub const DEFAULT_MAX_REORDER_AHEAD: usize = 1024;

/// The `config` `config` carries.
pub const DEFAULT_MAX_REPORTED_NOTICES: usize = 1024;
/// Default cap on events queued for the host, see `config`.
pub const DEFAULT_MAX_QUEUED_EVENTS: usize = 100_000;
/// Default cap on the sample bytes queued for the host, see `config`.
pub const DEFAULT_MAX_QUEUED_BYTES: usize = 256 * 1024 * 1024;

/// Default cap on recorded buffering inputs, see `config`.
pub const DEFAULT_MAX_RECORDED_BUFFER_INPUTS: usize = 1_000_000;

/// Default cookie and challenge bounds, see `config`: the 4096-byte cookie and
/// 50 cookies per origin RFC 6265 §6.1 asks a user agent to support, a 1024-byte path, a 16 KiB
/// `Cookie` header and 16 challenges per response.
pub const DEFAULT_AUTH_LIMITS: broadcast_auth::AuthLimits = broadcast_auth::AuthLimits {
    max_cookie_bytes: 4096,
    max_cookies: 50,
    max_path_bytes: 1024,
    max_header_bytes: 16 * 1024,
    max_challenges: 16,
};

/// Default `config` (120 ms, libsrt's default), which suits a LAN or a
/// well-provisioned WAN. The negotiated value is the larger of this and the peer's.
pub const DEFAULT_LATENCY: Duration = Duration::from_millis(120);
/// Default `config`' handshake bound: libsrt's 3 s connect
/// timeout.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// Default `config`' peer-idle bound: libsrt's 5 s peer
/// idle timeout.
pub const DEFAULT_PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default `config`: a 250 ms handshake retransmit, a 1 s Keep-Alive, a
/// 500 ms key-material resend and a 100 ms KMREQ floor.
pub const DEFAULT_CADENCE: srt_runtime::link::LinkCadence = srt_runtime::link::LinkCadence {
    handshake_retransmit: Duration::from_millis(250),
    keepalive: Duration::from_secs(1),
    km_resend: Duration::from_millis(500),
    kmreq_min_interval: Duration::from_millis(100),
};

/// Default start lead for VOD sources (HLS with `EXT-X-ENDLIST`, finite TS).
pub const DEFAULT_VOD_START_LEAD: Duration = Duration::from_secs(1);
/// Default start lead for live HLS.
pub const DEFAULT_LIVE_START_LEAD: Duration = Duration::from_secs(6);
/// Default lead at or below which a started gate pauses.
pub const DEFAULT_PAUSE_LEAD: Duration = Duration::ZERO;

/// Default `config`: about 190 ms of a 10 Mbit/s stream (7 TS packets per
/// RTP packet), more than the reordering ordinary IP paths produce.
pub const DEFAULT_REORDER_PACKETS: usize = 128;
/// Default `config`: 4 MiB, about 3 000 whole 1 316-byte RTP payloads, far
/// past any window a 16-bit sequence space can hold.
pub const DEFAULT_REORDER_BYTES: usize = 4 * 1024 * 1024;
/// Default `config`: 100 ms.
pub const DEFAULT_REORDER_WAIT: Duration = Duration::from_millis(100);

/// Bytes in one mebibyte.
pub const MIB: usize = 1 << 20;

/// Default `config`: the values the TS demuxer used before they
/// became the caller's.
pub const DEFAULT_TS_DEMUX: TsDemuxLimits =
    TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(4 * MIB)
        .with_max_probe_backlog_total_bytes(usize::MAX)
        .with_max_unattributed_bytes(4 * MIB)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);

/// Default `config`: the values the RTP depacketiser used before they
/// became the caller's. A session replaces its loss-event cap with
/// `Config::max_queued_events`, so the cap stated here is not used.
pub const DEFAULT_RTP: RtpStreamLimits =
    RtpStreamLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_au_bytes(4 * MIB)
        .with_max_reorder_window(256)
        .with_reorder_depth(16)
        .with_max_loss_events(core::num::NonZeroUsize::MAX)
        .with_max_track_wall_skew(core::time::Duration::from_secs(3600));

/// Default `config`.
pub const DEFAULT_RTP_ALIGN_HELD_SAMPLES: usize = 256;

/// Smallest start timeout `config` produces.
/// Default start timeout: how long a pull waits for the first byte.
pub const DEFAULT_START_TIMEOUT: Duration = Duration::from_millis(15_000);
/// Default stall notice: how long without progress before the stall event.
pub const DEFAULT_STALL_NOTICE: Duration = Duration::from_millis(5_000);
/// Default stall reconnect: how long a stalled pull waits before reconnecting.
pub const DEFAULT_STALL_RECONNECT: Duration = Duration::from_secs(30);
/// Default `config`.
pub const DEFAULT_MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// Default `config`: a stalled stream reports once a second, then backs
/// off.
pub const DEFAULT_STALL_NOTICE_REPEAT: Duration = Duration::from_secs(1);
/// Default `config`: each repeat waits twice as long as the one before.
pub const DEFAULT_STALL_NOTICE_GROWTH: u32 = 2;
/// Default `config`.
pub const DEFAULT_MAX_STALL_NOTICES_PER_POLL: u32 = 64;
/// Default minimum interval between reconnect attempts.
pub const DEFAULT_MIN_RECONNECT_INTERVAL: Duration = Duration::from_millis(1_000);

pub fn ts_http_config() -> TsHttpConfig {
    TsHttpConfig::new(
        broadcast_client::bounds::TsHttpTimings {
            start_timeout: DEFAULT_START_TIMEOUT,
            stall_notice: DEFAULT_STALL_NOTICE,
            stall_reconnect: DEFAULT_STALL_RECONNECT,
            min_reconnect_interval: DEFAULT_MIN_RECONNECT_INTERVAL,
            max_retry_after: DEFAULT_MAX_RETRY_AFTER,
            stall_notice_repeat: DEFAULT_STALL_NOTICE_REPEAT,
            read_ahead_slice: DEFAULT_READ_AHEAD_SLICE,
            min_span: Duration::from_millis(1),
        },
        broadcast_client::bounds::TsHttpBounds {
            backoff: BackoffSteps {
                steps: DEFAULT_BACKOFF_STEPS.to_vec(),
                cap: DEFAULT_BACKOFF_CAP,
            },
            healthy_connection: DEFAULT_HEALTHY_CONNECTION,
            ts_demux: DEFAULT_TS_DEMUX,
            rtp: DEFAULT_RTP,
            rtp_align_held_samples: DEFAULT_RTP_ALIGN_HELD_SAMPLES,
            max_read_ahead_slices: DEFAULT_MAX_READ_AHEAD_SLICES,
            stall_notice_growth: DEFAULT_STALL_NOTICE_GROWTH,
            max_stall_notices_per_poll: DEFAULT_MAX_STALL_NOTICES_PER_POLL,
            max_reconnect_attempts: broadcast_net::backoff::RetryLimit::Forever,
            max_refused_reason_bytes: 256,
        },
        ReadAhead::Unlimited,
    )
    .expect("the shipped TS-over-HTTP numbers pass TsHttpConfig::validate")
}

pub fn playout_config() -> PlayoutConfig {
    PlayoutConfig::new(broadcast_client::bounds::PlayoutLeads {
        vod_start_lead: DEFAULT_VOD_START_LEAD,
        live_start_lead: DEFAULT_LIVE_START_LEAD,
        pause_lead: DEFAULT_PAUSE_LEAD,
    })
}

pub fn udp_config() -> UdpConfig {
    UdpConfig::new(
        broadcast_net::net::UdpOptions::default(),
        broadcast_client::bounds::UdpReorderLimits {
            reorder_packets: DEFAULT_REORDER_PACKETS,
            reorder_bytes: DEFAULT_REORDER_BYTES,
            reorder_wait: DEFAULT_REORDER_WAIT,
        },
    )
}

pub fn srt_caller_config() -> SrtCallerConfig {
    SrtCallerConfig::new(
        broadcast_client::bounds::SrtTimings {
            latency: DEFAULT_LATENCY,
            timeouts: Timeouts::new(
                Duration::from_secs(10),
                DEFAULT_HANDSHAKE_TIMEOUT,
                DEFAULT_PEER_IDLE_TIMEOUT,
                Duration::from_secs(10),
            ),
            cadence: DEFAULT_CADENCE,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_retransmit_after: Duration::from_micros(83_333),
            handshake_max_retries: 12,
            drift_window: core::num::NonZeroU32::new(1000).expect("non-zero"),
            arq: srt_runtime::arq::ArqBounds {
                receiver: srt_runtime::arq::ReceiverBounds {
                    max_tracked_window: 1 << 18,
                    max_pending_skips: 1024,
                    max_outstanding_acks: 1024,
                },
                sender: srt_runtime::arq::SenderBounds {
                    max_nak_seqs_per_packet: 1 << 16,
                    min_retransmit_interval: Duration::from_millis(20),
                    pacing_burst_packets: 16,
                },
            },
        },
        broadcast_net::net::UdpOptions::new(),
    )
}

pub fn config() -> Config {
    Config::new(
        broadcast_client::bounds::SessionLimits {
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_manifest_bytes: DEFAULT_MAX_MANIFEST_BYTES,
            max_segment_bytes: DEFAULT_MAX_SEGMENT_BYTES,
            max_key_bytes: DEFAULT_MAX_KEY_BYTES,
            max_inflight_segments: DEFAULT_MAX_INFLIGHT_SEGMENTS,
            max_queued_events: DEFAULT_MAX_QUEUED_EVENTS,
            max_queued_bytes: DEFAULT_MAX_QUEUED_BYTES,
            max_recorded_buffer_inputs: DEFAULT_MAX_RECORDED_BUFFER_INPUTS,
            keep_lane_ceiling: DEFAULT_KEEP_LANE_CEILING,
            max_reorder_ahead: DEFAULT_MAX_REORDER_AHEAD,
            max_reported_notices: DEFAULT_MAX_REPORTED_NOTICES,
            max_sdp_tracks: DEFAULT_MAX_SDP_TRACKS,
            max_parked_prefixes: DEFAULT_MAX_PARKED_PREFIXES,
            parked_segments: DEFAULT_PARKED_SEGMENTS,
            tracks_hold_max_input_bytes: DEFAULT_TRACKS_HOLD_MAX_INPUT_BYTES,
            tracks_hold_quiet_input_bytes: DEFAULT_TRACKS_HOLD_QUIET_INPUT_BYTES,
            si_gate_capacity: core::num::NonZeroUsize::new(65_536).expect("non-zero"),
        },
        broadcast_client::bounds::SessionTimings {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            segment_timeout: DEFAULT_SEGMENT_TIMEOUT,
            segment_inactivity_timeout: DEFAULT_SEGMENT_INACTIVITY_TIMEOUT,
            hls_key_timeout: DEFAULT_HLS_KEY_TIMEOUT,
            wake_tick: DEFAULT_WAKE_TICK,
            track_silence_margin: DEFAULT_TRACK_SILENCE_MARGIN,
            start_pending_track_wait: DEFAULT_START_PENDING_TRACK_WAIT,
            start_pending_track_hard_cap: DEFAULT_START_PENDING_TRACK_HARD_CAP,
            tracks_hold: broadcast_client::TracksHold::Bounded {
                max_media: DEFAULT_TRACKS_HOLD_MAX_MEDIA,
                max_wall: DEFAULT_TRACKS_HOLD_MAX_WALL,
            },
            tracks_hold_settle: Duration::from_millis(500),
        },
        broadcast_client::bounds::RetryBounds {
            backoff: BackoffSteps {
                steps: DEFAULT_BACKOFF_STEPS.to_vec(),
                cap: DEFAULT_BACKOFF_CAP,
            },
            healthy_connection: DEFAULT_HEALTHY_CONNECTION,
            max_key_failures: DEFAULT_MAX_KEY_FAILURES,
            max_segment_failures: DEFAULT_MAX_SEGMENT_FAILURES,
            max_unauthenticated_replays: DEFAULT_MAX_UNAUTHENTICATED_REPLAYS,
            max_passes_per_instant: DEFAULT_MAX_PASSES_PER_INSTANT,
        },
        broadcast_client::bounds::EngineBounds {
            auth_limits: DEFAULT_AUTH_LIMITS,
            hls_limits: broadcast_hls::limits::Limits {
                max_playlist_bytes: DEFAULT_MAX_MANIFEST_BYTES,
                max_segments: 1_000_000,
                max_segment_bytes: DEFAULT_MAX_SEGMENT_BYTES,
            },
            dash_limits: broadcast_dash::limits::Limits {
                max_bytes: DEFAULT_MAX_MANIFEST_BYTES,
                max_depth: 32,
                max_elements: 100_000,
                max_attribute_bytes: 8 * 1024,
                max_attributes: 256,
                max_periods: 1_000,
                max_adaptation_sets: 1_000,
                max_representations: 1_000,
                max_timeline_entries: 100_000,
                max_base_urls: 64,
                max_segment_urls: 100_000,
            },
            hls_bounds: DEFAULT_HLS_BOUNDS,
            isobmff_limits: DEFAULT_ISOBMFF_LIMITS,
            rtsp_limits: DEFAULT_RTSP_LIMITS,
            timeline_jump: Some(transmux::TimelineJumpConfig::new(
                core::time::Duration::from_secs(1),
                core::time::Duration::from_secs(5),
            )),
            rtmp_play: broadcast_client::bounds::RtmpPlayBounds {
                limits: rtmp_runtime::client::ClientLimits {
                    chunk: rtmp_runtime::chunk::ChunkLimits {
                        max_chunk_size: 16 * 1024 * 1024,
                        max_message_len: 8 * 1024 * 1024,
                        max_csids: 64,
                        max_in_progress_bytes: 16 * 1024 * 1024,
                    },
                    amf0: rtmp_runtime::amf0::Amf0Limits {
                        max_depth: 32,
                        max_values: 4096,
                    },
                },
                chunk_size: 4096,
                window_ack_size: 2_500_000,
                play_buffer: Duration::from_secs(3),
                flv_max_resync_bytes: FLV_MAX_RESYNC_BYTES,
            },
        },
        broadcast_client::bounds::SourceTuning {
            ts_http: ts_http_config(),
            dash: dash_config(),
            smooth: smooth_tuning(),
            udp: udp_config(),
            srt: srt_caller_config(),
            playout: playout_config(),
        },
        controller_config(),
    )
}

fn controller_config() -> buffering_runtime::ControllerConfig {
    buffering_runtime::ControllerConfig::new(
        buffering_runtime::JitterConfig::for_profile(broadcast_core::Profile::Server),
        buffering_runtime::PolicyConfig::for_profile(broadcast_core::Profile::Server),
        Duration::from_millis(20),
        Duration::from_millis(200),
        16,
        16,
    )
    .expect("a valid buffering configuration")
}
