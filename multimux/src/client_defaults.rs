//! The `broadcast-client` session settings every pull source of this crate opens with: the
//! library supplies none, so the numbers live here.

use core::num::NonZeroUsize;
use core::time::Duration;

use broadcast_client::TsHttpConfig;
use broadcast_client::events::ReadAhead;
use broadcast_client::srt::SrtCallerConfig;
use broadcast_client::udp::UdpConfig;
use broadcast_client::{Config, PlayoutConfig};
use broadcast_net::backoff::BackoffSteps;
use broadcast_net::timeouts::Timeouts;
use dash_runtime::client::config::DashConfig;

/// The timeline-jump thresholds every route's client and segmenter use: this
/// server's bound, the values `transmux` used to impose (a backward step past
/// 1 s, or a forward step past the elapsed delivery time plus 5 s, marks a new
/// timeline).
pub(crate) const TIMELINE_JUMP: transmux::TimelineJumpConfig =
    transmux::TimelineJumpConfig::new(Duration::from_secs(1), Duration::from_secs(5));
use transmux::{RtpStreamLimits, TsDemuxLimits};

/// Default time allowed for an SRT caller to establish a connection.
pub const DEFAULT_SRT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default time allowed for an SRT send to complete.
pub const DEFAULT_SRT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Default upper bound on how long an early reconnect retry is delayed.
pub const DEFAULT_EARLY_RETRY_CAP: Duration = Duration::from_secs(1);
/// Default wall-clock duration of one read-ahead slice of a pulled stream.
pub const DEFAULT_READ_AHEAD_SLICE: Duration = Duration::from_millis(100);
/// Default maximum number of read-ahead slices held for a pulled stream.
pub const DEFAULT_MAX_READ_AHEAD_SLICES: usize = 4096;
/// Default extra time a rendition is held after its leader goes silent.
pub const DEFAULT_TRACK_SILENCE_MARGIN: Duration = Duration::from_millis(500);
/// Default number of parked prefix buffers an input may keep.
pub const DEFAULT_MAX_PARKED_PREFIXES: usize = 8;
/// Default number of parked segments an input may keep.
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

/// Default bytes of pending HLS data held before the client applies back-pressure.
pub const HLS_PENDING_BYTES: usize = 64 * 1024 * 1024;
/// Default number of pending HLS errors held before the client applies back-pressure.
pub const HLS_PENDING_ERRORS: usize = 256;
/// Default number of HLS init segments held for reuse.
pub const HLS_INIT_SLOTS: usize = 64;
/// Default number of HLS diagnostics reported to the host.
pub const HLS_REPORTED_DIAGNOSTICS: usize = 4096;
/// Default wait for the next playlist reload from the origin.
pub const HLS_RELOAD_WAIT: Duration = Duration::from_secs(60);
/// Default byte size of one feed to the HLS demuxer.
pub const HLS_DEMUX_FEED_BYTES: usize = 64 * 1024;
/// Part/Segment fetches an HLS client has handed out and not yet had answered.
pub const HLS_MAX_OUTSTANDING_FETCHES: usize = 32;

/// A live origin's playlist reload is retried for as long as the source runs.
pub const HLS_PLAYLIST_RETRIES_FOREVER: u32 = u32::MAX;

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
        max_segment_failures: DEFAULT_MAX_SEGMENT_FAILURES,
        max_playlist_failures: HLS_PLAYLIST_RETRIES_FOREVER,
    };
/// Default bounds on an HLS playlist the pull client reads.
pub const DEFAULT_HLS_LIMITS: broadcast_hls::limits::Limits = broadcast_hls::limits::Limits {
    max_playlist_bytes: DEFAULT_MAX_MANIFEST_BYTES,
    max_segments: 1_000_000,
    max_segment_bytes: DEFAULT_MAX_SEGMENT_BYTES,
};

/// Default bounds on an MPD multimux reads: a pulled or published manifest and
/// the origin's own re-parse of the MPD it rendered.
pub const DEFAULT_MPD_LIMITS: broadcast_dash::limits::Limits = broadcast_dash::limits::Limits {
    max_bytes: 4 * 1024 * 1024,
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
/// The DASH engine settings `config` carries.
const DASH_TIMINGS: dash_runtime::client::config::DashTimings =
    dash_runtime::client::config::DashTimings {
        utc_timeout: Duration::from_secs(2),
        utc_wait: Duration::from_secs(5),
        utc_max_rtt: Duration::from_secs(2),
        utc_resync: Some(Duration::from_secs(600)),
        host_clock_uncertainty: Duration::from_millis(500),
        availability_margin: Duration::ZERO,
        early_retry: Duration::from_millis(250),
        early_retry_cap: DEFAULT_EARLY_RETRY_CAP,
        early_grace: Duration::from_secs(1),
        min_mpd_refresh: Duration::from_secs(1),
        missing_tail_max: Duration::from_millis(50),
        forced_resync_min_gap: Duration::from_secs(30),
        http_ntp_resolution: Duration::from_millis(1),
    };
const DASH_BOUNDS: dash_runtime::client::config::DashBounds =
    dash_runtime::client::config::DashBounds {
        rotate_after_failures: 2,
        max_remembered_done: 4096,
        address: dash_runtime::limits::AddressBounds {
            max_timeline_segments: 1_000_000,
            max_base_candidates: 64,
        },
        utc_max_body_bytes: 4 * 1024,
    };

/// Elements the Smooth manifest may hold.
pub const DEFAULT_SMOOTH_MAX_ELEMENTS: usize = 100_000;
/// Deepest element nesting the Smooth manifest may have.
pub const DEFAULT_SMOOTH_MAX_DEPTH: usize = 32;
/// Attributes on one Smooth manifest element.
pub const DEFAULT_SMOOTH_MAX_ATTRIBUTES: usize = 256;
/// Most chunks one Smooth `StreamIndex`'s `c@r` runs may expand to.
pub const DEFAULT_SMOOTH_MAX_CHUNK_RUN: usize = 100_000;
/// Longest Smooth `CodecPrivateData` hex string.
pub const DEFAULT_SMOOTH_MAX_CODEC_PRIVATE_DATA_HEX_LEN: usize = 65_536;
/// Longest Smooth manifest attribute value: twice the largest `CodecPrivateData`.
pub const DEFAULT_SMOOTH_MAX_ATTRIBUTE_BYTES: usize = 128 * 1024;
/// Fragments before the live edge a Smooth live join starts at.
pub const DEFAULT_SMOOTH_LIVE_JOIN_FRAGMENTS: usize = 2;
/// Consecutive refreshes lacking a Smooth stream before it is abandoned.
pub const DEFAULT_SMOOTH_MAX_REFRESH_MISSES: u32 = 5;
/// Smooth fragment bytes held back until every stream has announced its track id.
pub const DEFAULT_SMOOTH_MAX_HELD_BYTES: usize = 32 * 1024 * 1024;
/// Longest Smooth fragment body accepted.
pub const DEFAULT_SMOOTH_MAX_FRAGMENT_BYTES: usize = 16 * 1024 * 1024;
/// Chunks one Smooth stream's plan may hold.
pub const DEFAULT_SMOOTH_MAX_PLAN_LEN: usize = 10_000;
/// Shortest Smooth live manifest refresh wait.
pub const DEFAULT_SMOOTH_REFRESH_MIN: Duration = Duration::from_millis(500);
/// Longest Smooth live manifest refresh wait.
pub const DEFAULT_SMOOTH_REFRESH_MAX: Duration = Duration::from_secs(5);

/// Default Smooth engine numbers.
pub fn smooth_tuning() -> smooth_runtime::SmoothTuning {
    smooth_runtime::SmoothTuning {
        manifest: broadcast_smooth::SmoothLimits {
            xml: broadcast_common::xml_chars::XmlLimits {
                max_bytes: DEFAULT_MAX_MANIFEST_BYTES,
                max_depth: DEFAULT_SMOOTH_MAX_DEPTH,
                max_elements: DEFAULT_SMOOTH_MAX_ELEMENTS,
                max_attribute_bytes: DEFAULT_SMOOTH_MAX_ATTRIBUTE_BYTES,
                max_attributes: DEFAULT_SMOOTH_MAX_ATTRIBUTES,
            },
            max_chunk_run: DEFAULT_SMOOTH_MAX_CHUNK_RUN,
            max_codec_private_data_hex_len: DEFAULT_SMOOTH_MAX_CODEC_PRIVATE_DATA_HEX_LEN,
        },
        live_join_fragments: DEFAULT_SMOOTH_LIVE_JOIN_FRAGMENTS,
        max_fragment_failures: DEFAULT_MAX_SEGMENT_FAILURES,
        max_manifest_failures: DEFAULT_MAX_KEY_FAILURES,
        max_refresh_misses: DEFAULT_SMOOTH_MAX_REFRESH_MISSES,
        max_held_bytes: DEFAULT_SMOOTH_MAX_HELD_BYTES,
        max_fragment_bytes: DEFAULT_SMOOTH_MAX_FRAGMENT_BYTES,
        max_plan_len: DEFAULT_SMOOTH_MAX_PLAN_LEN,
        refresh_min: DEFAULT_SMOOTH_REFRESH_MIN,
        refresh_max: DEFAULT_SMOOTH_REFRESH_MAX,
    }
}

/// Builds the `DashConfig` this origin uses: caller-independent timings and bounds.
pub fn dash_config() -> DashConfig {
    DashConfig::new(DASH_TIMINGS, DASH_BOUNDS)
}
/// The RTMP chunk bounds every RTMP session of this crate holds its peer to.
pub const RTMP_CHUNK_LIMITS: rtmp_runtime::chunk::ChunkLimits = rtmp_runtime::chunk::ChunkLimits {
    max_chunk_size: 16 * 1024 * 1024,
    max_message_len: 8 * 1024 * 1024,
    max_csids: 64,
    max_in_progress_bytes: 16 * 1024 * 1024,
};
/// The RTMP AMF0 bounds every RTMP session of this crate decodes under.
pub const RTMP_AMF0_LIMITS: rtmp_runtime::amf0::Amf0Limits = rtmp_runtime::amf0::Amf0Limits {
    max_depth: 32,
    max_values: 4096,
};
/// The most bytes an FLV demuxer examines per feed looking for a tag chain
/// behind a damaged header: 1 MiB.
pub const RTMP_FLV_MAX_RESYNC_BYTES: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(1 << 20) {
        Some(bytes) => bytes,
        None => core::num::NonZeroUsize::MIN,
    };
/// The bounds every FLV demuxer of this crate runs under.
pub const RTMP_FLV_LIMITS: transmux::FlvDemuxLimits =
    transmux::FlvDemuxLimits::new(RTMP_AMF0_LIMITS, RTMP_FLV_MAX_RESYNC_BYTES);
/// The inbound command body an RTMP ingest parses before refusing it.
pub const RTMP_MAX_COMMAND_LEN: usize = 64 * 1024;
/// Publishes with a wrong stream key tolerated on one RTMP ingest connection.
pub const RTMP_MAX_FAILED_PUBLISH_ATTEMPTS: u32 = 3;
/// Chunk size an RTMP session announces.
pub const RTMP_CHUNK_SIZE: u32 = 4096;
/// Window Acknowledgement Size an RTMP session announces.
pub const RTMP_WINDOW_ACK_SIZE: u32 = 2_500_000;
/// Set Peer Bandwidth an RTMP ingest announces.
pub const RTMP_PEER_BANDWIDTH: u32 = 2_500_000;
/// Playback buffer an RTMP pull announces before `play`.
pub const RTMP_PLAY_BUFFER: Duration = Duration::from_secs(3);

/// The sans-IO session settings of an RTMP ingest (server) session.
pub fn rtmp_server_session_config() -> rtmp_runtime::server::RtmpServerConfig {
    rtmp_runtime::server::RtmpServerConfig::new(
        rtmp_runtime::server::ServerLimits {
            chunk: RTMP_CHUNK_LIMITS,
            amf0: RTMP_AMF0_LIMITS,
            max_command_len: RTMP_MAX_COMMAND_LEN,
            max_failed_publish_attempts: RTMP_MAX_FAILED_PUBLISH_ATTEMPTS,
        },
        RTMP_CHUNK_SIZE,
        RTMP_WINDOW_ACK_SIZE,
        RTMP_PEER_BANDWIDTH,
    )
}

/// The sans-IO session settings of an RTMP publish (client) session.
pub fn rtmp_client_session_config() -> rtmp_runtime::client::RtmpClientConfig {
    rtmp_runtime::client::RtmpClientConfig::new(
        rtmp_runtime::client::ClientLimits {
            chunk: RTMP_CHUNK_LIMITS,
            amf0: RTMP_AMF0_LIMITS,
        },
        RTMP_CHUNK_SIZE,
        RTMP_WINDOW_ACK_SIZE,
        RTMP_PLAY_BUFFER,
    )
}

/// The RTMP pull bounds `config` carries.
pub const RTMP_PLAY_BOUNDS: broadcast_client::bounds::RtmpPlayBounds =
    broadcast_client::bounds::RtmpPlayBounds {
        limits: rtmp_runtime::client::ClientLimits {
            chunk: RTMP_CHUNK_LIMITS,
            amf0: RTMP_AMF0_LIMITS,
        },
        chunk_size: RTMP_CHUNK_SIZE,
        window_ack_size: RTMP_WINDOW_ACK_SIZE,
        play_buffer: RTMP_PLAY_BUFFER,
        flv_max_resync_bytes: RTMP_FLV_MAX_RESYNC_BYTES,
    };

/// The SRT ARQ bounds every SRT connection of this crate runs on.
pub const SRT_ARQ_BOUNDS: srt_runtime::arq::ArqBounds = srt_runtime::arq::ArqBounds {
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
};
/// Every bounded channel of an SRT connection and listener: 4096 inbound datagrams, 1024
/// unrouted datagrams, 1024 application payloads to send, 4096 delivered items to read and 64
/// pending accepts.
pub const SRT_CHANNELS: srt_runtime::io::ChannelCapacities = srt_runtime::io::ChannelCapacities {
    rx: NonZeroUsize::new(4096).unwrap(),
    unrouted: NonZeroUsize::new(1024).unwrap(),
    send: NonZeroUsize::new(1024).unwrap(),
    deliver: NonZeroUsize::new(4096).unwrap(),
    accept: NonZeroUsize::new(64).unwrap(),
};
/// Fresh in-sequence packets per TSBPD drift-sampling window. The SRT draft gives no number, so
/// the origin chooses 1000, matching the effective value before the bound became caller-supplied.
pub const SRT_DRIFT_SAMPLE_COUNT: u32 = 1000;
/// Longest reason reported for a refused (429/503) response, in bytes.
pub const MAX_REFUSED_REASON_BYTES: usize = 256;
/// LiveCC `MAXBW` of every SRT connection the origin runs, 1 Gbit/s.
pub const SRT_MAX_BW: srt_runtime::livecc::MaxBwConfig =
    srt_runtime::livecc::MaxBwConfig::Set(125_000_000);
/// How long an SRT close waits for ACKs of already-sent packets before reporting the tail as
/// damage. The caller's preset; equal on every deployment profile.
pub const SRT_CLOSE: srt_runtime::io::CloseTimings =
    srt_runtime::io::CloseTimings::for_profile(broadcast_core::Profile::Server);

const SRT_MTU: u32 = 1500;
const SRT_FLOW_WINDOW: u32 = 8192;
const SRT_HANDSHAKE_RETRANSMIT_AFTER: Duration = Duration::from_micros(83_333);
const SRT_HANDSHAKE_MAX_RETRIES: u32 = 12;
const SI_GATE_CAPACITY: core::num::NonZeroUsize = match core::num::NonZeroUsize::new(65_536) {
    Some(n) => n,
    None => core::num::NonZeroUsize::MIN,
};
const TRACKS_HOLD_SETTLE: Duration = Duration::from_millis(500);
const BUFFERING_STARVE_THRESHOLD: Duration = Duration::from_millis(20);
const BUFFERING_NODATA_AFTER: Duration = Duration::from_millis(200);
const BUFFERING_EVENT_QUEUE_CAP: usize = 16;
const BUFFERING_MAX_TRACKS: usize = 16;

/// The SRT handshake an SRT route of this crate advertises: 120 ms latency, a 1500-byte MTU and an
/// 8192-packet flow window, with an unanswered handshake packet re-sent every 83.333 ms for up to 12
/// retransmissions (about a 1 s connect budget).
pub fn srt_handshake_config() -> srt_runtime::HandshakeConfig {
    srt_runtime::HandshakeConfig::new(
        DEFAULT_LATENCY,
        SRT_MTU,
        SRT_FLOW_WINDOW,
        SRT_HANDSHAKE_RETRANSMIT_AFTER,
        SRT_HANDSHAKE_MAX_RETRIES,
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
pub const DEFAULT_TS_DEMUX: TsDemuxLimits = TsDemuxLimits::new(
    core::num::NonZeroUsize::MAX,
    4 * MIB,
    usize::MAX,
    4 * MIB,
    MIB,
    512,
    2048,
    64 << 20,
);

/// Default `config`: the values the RTP depacketiser used before they
/// became the caller's. A session replaces its loss-event cap with
/// `Config::max_queued_events`, so the cap stated here is not used.
pub const DEFAULT_RTP: RtpStreamLimits = RtpStreamLimits::new(
    4 * MIB,
    256,
    16,
    core::num::NonZeroUsize::MAX,
    core::time::Duration::from_secs(3600),
);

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

/// Builds the `TsHttpConfig` this origin uses for TS-over-HTTP pulls.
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
            max_refused_reason_bytes: MAX_REFUSED_REASON_BYTES,
        },
        ReadAhead::Unlimited,
    )
    .expect("the shipped TS-over-HTTP numbers pass TsHttpConfig::validate")
}

/// Builds the `PlayoutConfig` this origin uses for linear playout inputs.
pub fn playout_config() -> PlayoutConfig {
    PlayoutConfig::new(broadcast_client::bounds::PlayoutLeads {
        vod_start_lead: DEFAULT_VOD_START_LEAD,
        live_start_lead: DEFAULT_LIVE_START_LEAD,
        pause_lead: DEFAULT_PAUSE_LEAD,
    })
}

/// Builds the `UdpConfig` this origin uses for UDP sources.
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

/// Builds the `SrtCallerConfig` this origin uses for SRT caller sources.
pub fn srt_caller_config() -> SrtCallerConfig {
    SrtCallerConfig::new(
        broadcast_client::bounds::SrtTimings {
            latency: DEFAULT_LATENCY,
            timeouts: Timeouts::new(
                DEFAULT_SRT_CONNECT_TIMEOUT,
                DEFAULT_HANDSHAKE_TIMEOUT,
                DEFAULT_PEER_IDLE_TIMEOUT,
                DEFAULT_SRT_WRITE_TIMEOUT,
            ),
            cadence: DEFAULT_CADENCE,
            mtu: SRT_MTU,
            max_flow_window_size: SRT_FLOW_WINDOW,
            handshake_retransmit_after: SRT_HANDSHAKE_RETRANSMIT_AFTER,
            handshake_max_retries: SRT_HANDSHAKE_MAX_RETRIES,
            arq: SRT_ARQ_BOUNDS,
            drift_window: core::num::NonZeroU32::new(SRT_DRIFT_SAMPLE_COUNT)
                .expect("the origin's drift window is non-zero"),
        },
        broadcast_net::net::UdpOptions::new(),
    )
}

/// Builds the `Config` this origin uses for shared client sessions.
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
            si_gate_capacity: SI_GATE_CAPACITY,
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
            tracks_hold_settle: TRACKS_HOLD_SETTLE,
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
            hls_limits: DEFAULT_HLS_LIMITS,
            dash_limits: DEFAULT_MPD_LIMITS,
            hls_bounds: DEFAULT_HLS_BOUNDS,
            isobmff_limits: DEFAULT_ISOBMFF_LIMITS,
            rtsp_limits: DEFAULT_RTSP_LIMITS,
            timeline_jump: Some(TIMELINE_JUMP),
            rtmp_play: RTMP_PLAY_BOUNDS,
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
        buffering_runtime::JitterConfig::DEFAULT,
        buffering_runtime::PolicyConfig::DEFAULT,
        BUFFERING_STARVE_THRESHOLD,
        BUFFERING_NODATA_AFTER,
        BUFFERING_EVENT_QUEUE_CAP,
        BUFFERING_MAX_TRACKS,
    )
    .expect("a valid buffering configuration")
}
