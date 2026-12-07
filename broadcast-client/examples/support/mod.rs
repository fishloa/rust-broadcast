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
    hls_runtime::client::ClientBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_pending_keyed_bytes(HLS_PENDING_BYTES)
        .with_max_pending_demux_bytes(HLS_PENDING_BYTES)
        .with_max_pending_errors(HLS_PENDING_ERRORS)
        .with_max_init_slots(HLS_INIT_SLOTS)
        .with_max_init_bytes(HLS_PENDING_BYTES)
        .with_max_reported_diagnostics(HLS_REPORTED_DIAGNOSTICS)
        .with_max_reload_wait(HLS_RELOAD_WAIT)
        .with_reload_divisor(core::num::NonZeroU32::MIN.saturating_add(1))
        .with_demux_feed_bytes(
            core::num::NonZeroUsize::MIN.saturating_add(HLS_DEMUX_FEED_BYTES - 1),
        )
        .with_max_outstanding_resource_fetches(
            core::num::NonZeroUsize::MIN.saturating_add(HLS_MAX_OUTSTANDING_FETCHES - 1),
        )
        .with_max_segment_failures(8)
        .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::Forever);
/// The ISO BMFF reader caps `config` carries for fMP4 init and segment bodies.
pub const DEFAULT_ISOBMFF_LIMITS: isobmff::Limits =
    isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(256 << 20)
        .with_max_samples_per_track(50_000_000)
        .with_max_sample_bytes(64 << 20)
        .with_max_fragment_bytes(64 << 20)
        .with_max_metadata_item_bytes(16 << 20)
        .with_max_items(u32::MAX)
        .with_max_properties(u32::MAX)
        .with_max_references(u32::MAX)
        .with_max_fragment_samples(u64::MAX)
        .with_max_item_ranges(u64::MAX)
        .with_max_zero_width_trun_samples(1 << 20)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(u64::MAX)
        .with_max_mdat_ranges_per_fragment(1 << 16)
        .with_max_top_level_boxes(1 << 20);
/// The Smooth engine settings `config` carries.
pub fn smooth_tuning() -> smooth_runtime::SmoothTuning {
    smooth_runtime::SmoothTuning::for_profile(broadcast_core::Profile::Headend)
        .with_manifest(
            broadcast_smooth::SmoothLimits::for_profile(broadcast_core::Profile::Headend)
                .with_xml(
                    broadcast_common::xml_chars::XmlLimits::for_profile(
                        broadcast_core::Profile::Headend,
                    )
                    .with_max_bytes(4 << 20)
                    .with_max_depth(32)
                    .with_max_elements(100_000)
                    .with_max_attribute_bytes(128 * 1024)
                    .with_max_attributes(256),
                )
                .with_max_chunk_run(100_000)
                .with_max_codec_private_data_hex_len(65_536),
        )
        .with_live_join_fragments(2)
        .with_max_fragment_failures(5)
        .with_max_manifest_failures(5)
        .with_max_refresh_misses(5)
        .with_max_held_bytes(32 << 20)
        .with_max_fragment_bytes(16 << 20)
        .with_max_plan_len(10_000)
        .with_refresh_min(Duration::from_millis(500))
        .with_refresh_max(Duration::from_secs(5))
}

/// The DASH engine settings `config` carries.
pub fn dash_config() -> DashConfig {
    DashConfig::new(
        dash_runtime::client::config::DashTimings::for_profile(broadcast_core::Profile::Headend)
            .with_utc_timeout(Duration::from_secs(2))
            .with_utc_wait(Duration::from_secs(5))
            .with_utc_max_rtt(Duration::from_secs(2))
            .with_utc_resync(Some(Duration::from_secs(600)))
            .with_host_clock_uncertainty(Duration::from_millis(500))
            .with_availability_margin(Duration::ZERO)
            .with_early_retry(Duration::from_millis(250))
            .with_early_retry_cap(Duration::from_secs(1))
            .with_early_grace(Duration::from_secs(1))
            .with_min_mpd_refresh(Duration::from_secs(1))
            .with_missing_tail_max(Duration::from_millis(50))
            .with_forced_resync_min_gap(Duration::from_secs(30))
            .with_http_ntp_resolution(Duration::from_millis(1)),
        dash_runtime::client::config::DashBounds::for_profile(broadcast_core::Profile::Headend)
            .with_rotate_after_failures(2)
            .with_max_remembered_done(4096)
            .with_address(
                dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
                    .with_max_timeline_segments(1_000_000)
                    .with_max_base_candidates(64),
            )
            .with_utc_max_body_bytes(4096),
    )
}
/// The RTSP session bounds `config` carries.
pub const DEFAULT_RTSP_LIMITS: rtsp_runtime::RtspLimits =
    rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_head_bytes(64 * 1024)
        .with_max_message_bytes(2 * 1024 * 1024)
        .with_max_inbound_bytes(1024 * 1024)
        .with_max_pending_requests(64)
        .with_max_session_warnings(16)
        .with_min_keepalive_interval(Duration::from_secs(1))
        .with_max_pending_media_frames(1024)
        .with_max_drain_items(64)
        .with_max_auth_retries(2)
        .with_max_auth_challenges(16);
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
pub const DEFAULT_AUTH_LIMITS: broadcast_auth::AuthLimits =
    broadcast_auth::AuthLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_cookie_bytes(4096)
        .with_max_cookies(50)
        .with_max_path_bytes(1024)
        .with_max_header_bytes(16 * 1024)
        .with_max_challenges(16);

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
        broadcast_client::bounds::TsHttpTimings::for_profile(broadcast_core::Profile::Headend)
            .with_start_timeout(DEFAULT_START_TIMEOUT)
            .with_stall_notice(DEFAULT_STALL_NOTICE)
            .with_stall_reconnect(DEFAULT_STALL_RECONNECT)
            .with_min_reconnect_interval(DEFAULT_MIN_RECONNECT_INTERVAL)
            .with_max_retry_after(DEFAULT_MAX_RETRY_AFTER)
            .with_stall_notice_repeat(DEFAULT_STALL_NOTICE_REPEAT)
            .with_read_ahead_slice(DEFAULT_READ_AHEAD_SLICE)
            .with_min_span(Duration::from_millis(1)),
        broadcast_client::bounds::TsHttpBounds::for_profile(broadcast_core::Profile::Headend)
            .with_backoff(BackoffSteps {
                steps: DEFAULT_BACKOFF_STEPS.to_vec(),
                cap: DEFAULT_BACKOFF_CAP,
            })
            .with_healthy_connection(DEFAULT_HEALTHY_CONNECTION)
            .with_ts_demux(DEFAULT_TS_DEMUX)
            .with_rtp(DEFAULT_RTP)
            .with_rtp_align_held_samples(DEFAULT_RTP_ALIGN_HELD_SAMPLES)
            .with_max_read_ahead_slices(DEFAULT_MAX_READ_AHEAD_SLICES)
            .with_stall_notice_growth(DEFAULT_STALL_NOTICE_GROWTH)
            .with_max_stall_notices_per_poll(DEFAULT_MAX_STALL_NOTICES_PER_POLL)
            .with_max_reconnect_attempts(broadcast_net::backoff::RetryLimit::Forever)
            .with_max_refused_reason_bytes(256),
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
        broadcast_client::bounds::UdpReorderLimits::for_profile(broadcast_core::Profile::Headend)
            .with_reorder_packets(DEFAULT_REORDER_PACKETS)
            .with_reorder_bytes(DEFAULT_REORDER_BYTES)
            .with_reorder_wait(DEFAULT_REORDER_WAIT),
    )
}

pub fn srt_caller_config() -> SrtCallerConfig {
    SrtCallerConfig::new(
        broadcast_client::bounds::SrtTimings::for_profile(broadcast_core::Profile::Headend)
            .with_latency(DEFAULT_LATENCY)
            .with_timeouts(
                Timeouts::for_profile(broadcast_core::Profile::Headend)
                    .with_connect(Duration::from_secs(10))
                    .with_handshake(DEFAULT_HANDSHAKE_TIMEOUT)
                    .with_read_idle(DEFAULT_PEER_IDLE_TIMEOUT)
                    .with_write(Duration::from_secs(10)),
            )
            .with_cadence(DEFAULT_CADENCE)
            .with_mtu(1500)
            .with_max_flow_window_size(8192)
            .with_handshake_retransmit_after(Duration::from_micros(83_333))
            .with_handshake_max_retries(12)
            .with_drift_window(core::num::NonZeroU32::new(1000).expect("non-zero"))
            .with_arq(
                srt_runtime::arq::ArqBounds::for_profile(broadcast_core::Profile::Headend)
                    .with_receiver(
                        srt_runtime::arq::ReceiverBounds::for_profile(
                            broadcast_core::Profile::Headend,
                        )
                        .with_max_tracked_window(1 << 18)
                        .with_max_pending_skips(1024)
                        .with_max_outstanding_acks(1024),
                    )
                    .with_sender(
                        srt_runtime::arq::SenderBounds::for_profile(
                            broadcast_core::Profile::Headend,
                        )
                        .with_max_nak_seqs_per_packet(1 << 16)
                        .with_min_retransmit_interval(Duration::from_millis(20))
                        .with_pacing_burst_packets(16),
                    ),
            ),
        broadcast_net::net::UdpOptions::new(),
    )
}

pub fn config() -> Config {
    Config::new(
        broadcast_core::Profile::Headend,
        broadcast_client::bounds::SessionLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_redirects(DEFAULT_MAX_REDIRECTS)
            .with_max_manifest_bytes(DEFAULT_MAX_MANIFEST_BYTES)
            .with_max_segment_bytes(DEFAULT_MAX_SEGMENT_BYTES)
            .with_max_key_bytes(DEFAULT_MAX_KEY_BYTES)
            .with_max_inflight_segments(DEFAULT_MAX_INFLIGHT_SEGMENTS)
            .with_max_queued_events(DEFAULT_MAX_QUEUED_EVENTS)
            .with_max_queued_bytes(DEFAULT_MAX_QUEUED_BYTES)
            .with_max_recorded_buffer_inputs(DEFAULT_MAX_RECORDED_BUFFER_INPUTS)
            .with_keep_lane_ceiling(DEFAULT_KEEP_LANE_CEILING)
            .with_max_reorder_ahead(DEFAULT_MAX_REORDER_AHEAD)
            .with_max_reported_notices(DEFAULT_MAX_REPORTED_NOTICES)
            .with_max_sdp_tracks(DEFAULT_MAX_SDP_TRACKS)
            .with_max_parked_prefixes(DEFAULT_MAX_PARKED_PREFIXES)
            .with_parked_segments(DEFAULT_PARKED_SEGMENTS)
            .with_tracks_hold_max_input_bytes(DEFAULT_TRACKS_HOLD_MAX_INPUT_BYTES)
            .with_tracks_hold_quiet_input_bytes(DEFAULT_TRACKS_HOLD_QUIET_INPUT_BYTES)
            .with_si_gate_capacity(core::num::NonZeroUsize::new(65_536).expect("non-zero")),
        broadcast_client::bounds::SessionTimings::for_profile(broadcast_core::Profile::Headend)
            .with_request_timeout(DEFAULT_REQUEST_TIMEOUT)
            .with_segment_timeout(DEFAULT_SEGMENT_TIMEOUT)
            .with_segment_inactivity_timeout(DEFAULT_SEGMENT_INACTIVITY_TIMEOUT)
            .with_hls_key_timeout(DEFAULT_HLS_KEY_TIMEOUT)
            .with_wake_tick(DEFAULT_WAKE_TICK)
            .with_track_silence_margin(DEFAULT_TRACK_SILENCE_MARGIN)
            .with_start_pending_track_wait(DEFAULT_START_PENDING_TRACK_WAIT)
            .with_start_pending_track_hard_cap(DEFAULT_START_PENDING_TRACK_HARD_CAP)
            .with_tracks_hold(broadcast_client::TracksHold::Bounded {
                max_media: DEFAULT_TRACKS_HOLD_MAX_MEDIA,
                max_wall: DEFAULT_TRACKS_HOLD_MAX_WALL,
            })
            .with_tracks_hold_settle(Duration::from_millis(500)),
        broadcast_client::bounds::RetryBounds::for_profile(broadcast_core::Profile::Headend)
            .with_backoff(BackoffSteps {
                steps: DEFAULT_BACKOFF_STEPS.to_vec(),
                cap: DEFAULT_BACKOFF_CAP,
            })
            .with_healthy_connection(DEFAULT_HEALTHY_CONNECTION)
            .with_max_key_failures(DEFAULT_MAX_KEY_FAILURES)
            .with_max_segment_failures(DEFAULT_MAX_SEGMENT_FAILURES)
            .with_max_unauthenticated_replays(DEFAULT_MAX_UNAUTHENTICATED_REPLAYS)
            .with_max_passes_per_instant(DEFAULT_MAX_PASSES_PER_INSTANT),
        broadcast_client::bounds::EngineBounds::for_profile(broadcast_core::Profile::Headend)
            .with_auth_limits(DEFAULT_AUTH_LIMITS)
            .with_hls_limits(
                broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_playlist_bytes(DEFAULT_MAX_MANIFEST_BYTES)
                    .with_max_segments(1_000_000)
                    .with_max_segment_bytes(DEFAULT_MAX_SEGMENT_BYTES),
            )
            .with_dash_limits(
                broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_bytes(DEFAULT_MAX_MANIFEST_BYTES)
                    .with_max_depth(32)
                    .with_max_elements(100_000)
                    .with_max_attribute_bytes(8 * 1024)
                    .with_max_attributes(256)
                    .with_max_periods(1_000)
                    .with_max_adaptation_sets(1_000)
                    .with_max_representations(1_000)
                    .with_max_timeline_entries(100_000)
                    .with_max_base_urls(64)
                    .with_max_segment_urls(100_000),
            )
            .with_hls_bounds(DEFAULT_HLS_BOUNDS)
            .with_isobmff_limits(DEFAULT_ISOBMFF_LIMITS)
            .with_rtsp_limits(DEFAULT_RTSP_LIMITS)
            .with_timeline_jump(Some(
                transmux::TimelineJumpConfig::for_profile(broadcast_core::Profile::Headend)
                    .with_backward(core::time::Duration::from_secs(1))
                    .with_forward_slack(core::time::Duration::from_secs(5)),
            ))
            .with_rtmp_play(
                broadcast_client::bounds::RtmpPlayBounds::for_profile(
                    broadcast_core::Profile::Headend,
                )
                .with_limits(
                    rtmp_runtime::client::ClientLimits::for_profile(
                        broadcast_core::Profile::Headend,
                    )
                    .with_chunk(
                        rtmp_runtime::chunk::ChunkLimits::for_profile(
                            broadcast_core::Profile::Headend,
                        )
                        .with_max_chunk_size(16 * 1024 * 1024)
                        .with_max_message_len(8 * 1024 * 1024)
                        .with_max_csids(64)
                        .with_max_in_progress_bytes(16 * 1024 * 1024),
                    )
                    .with_amf0(
                        rtmp_runtime::amf0::Amf0Limits::for_profile(
                            broadcast_core::Profile::Headend,
                        )
                        .with_max_depth(32)
                        .with_max_values(4096),
                    ),
                )
                .with_chunk_size(4096)
                .with_window_ack_size(2_500_000)
                .with_play_buffer(Duration::from_secs(3))
                .with_flv_max_resync_bytes(FLV_MAX_RESYNC_BYTES),
            ),
        broadcast_client::bounds::SourceTuning::for_profile(broadcast_core::Profile::Headend)
            .with_ts_http(ts_http_config())
            .with_dash(dash_config())
            .with_smooth(smooth_tuning())
            .with_udp(udp_config())
            .with_srt(srt_caller_config())
            .with_playout(playout_config()),
        controller_config(),
    )
}

fn controller_config() -> buffering_runtime::ControllerConfig {
    buffering_runtime::ControllerConfig::for_profile(broadcast_core::Profile::Headend)
        .with_jitter(buffering_runtime::JitterConfig::for_profile(
            broadcast_core::Profile::Server,
        ))
        .with_policy(buffering_runtime::PolicyConfig::for_profile(
            broadcast_core::Profile::Server,
        ))
        .with_starve_threshold(Duration::from_millis(20))
        .with_nodata_after(Duration::from_millis(200))
        .with_event_queue_cap(16)
        .with_max_tracks(16)
}
