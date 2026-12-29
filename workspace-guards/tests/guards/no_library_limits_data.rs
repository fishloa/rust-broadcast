//! Per-crate data for the `no_library_limits` guard. Every workspace member is
//! either a library crate in `TABLE` (the rule applies) or an application or
//! test crate in `EXEMPT` with its reason. A new crate adds a line to one of
//! them. `app_paths` names application modules inside a library crate. Each
//! `allow` entry is the exact trimmed source line with its reason; the lists
//! only shrink, and a stale entry fails.

use crate::no_library_limits::{Crate, Exemption};

pub const EXEMPT: &[Exemption] = &[
    (
        "multimux",
        "application crate (HTTP origin): holds the documented numbers the library crates take from it, and deliberately sizes its trunks, segmenters and followers with Profile::Server",
    ),
    (
        "dvb-tools",
        "application crate (analyzer CLI): holds the numbers it passes to the libraries",
    ),
    (
        "ts-fix",
        "application crate (stream-conditioning CLI): holds its own documented numbers",
    ),
    (
        "test-alloc",
        "unpublished test helper: the counting allocator budgets serve tests only",
    ),
    (
        "test-fixtures",
        "unpublished test helper: fixture resolution and bounded process runners serve tests only",
    ),
    (
        "test-harness",
        "unpublished test helper: shared test bridges, never part of a shipped library",
    ),
    (
        "examples/isobmff-private-format",
        "publish = false worked example of an outside-crate plug-in, not a library",
    ),
    (
        "tombstones/mp4-emsg",
        "tombstone: no code, only migration documentation",
    ),
    (
        "tombstones/rtcp-packet",
        "tombstone: no code, only migration documentation",
    ),
    (
        "tombstones/tshttp-runtime",
        "tombstone: no code, only migration documentation",
    ),
];

const RTSP_SETTINGS_NEW: &str = "Rtsp2Settings::new takes every field of the caller-built settings value (limits, timings, probe timeout), as docs/API-CONVENTIONS.md requires: no value is filled in by the library";
const RTSP_PROBE_PRESET: &str = "the rtsp2 probe bound's profile preset value, used only inside Rtsp2Settings::preset and Rtsp2Settings::new; the caller sets it with with_probe_timeout, and a probe answered later than 2 s only means the pull goes on in 1.0";
const ADAPTER_ENGINE_PRESET: &str = "the tokio adapter's driver and engine preset: every bound the caller sees (Timeouts: connect, handshake, read_idle, write) is the caller's, and the preset's own defaults (the driver's 64 KiB read buffer, the engine's queue bound) are constants the same on every profile; the choice stays inside the crate and reaches no public signature";
const WIRE_FIELD: &str =
    "wire-format field maximum or counted range fixed by the format's syntax, not a policy limit";
const SPEC_MODEL_NEW: &str = "spec model: every argument is a field the format codes, so the constructor changes only with the specification";
const PER_CALL_ARGUMENT: &str = "per-call argument struct the engine builds from its own configuration for one operation, not a configuration a caller stores";
const FORMAT_OPTIONS: &str = "per-format settings: every argument is a property of the carried format (its largest unit, continuity and duplicate rules), not deployment policy";
const STREAM_IDENTITY: &str = "the transport_stream_id is the output's identity, not a policy number; every policy number is in RemuxLimits";
const ALLOCATION_HINT: &str = "allocation hint only: the collection still grows to the parsed count, which the input length bounds";
const ALGORITHMIC_BOUND: &str = "algorithmic or arithmetic bound (overflow guard, loop termination, saturation or buffer sizing), not input-driven growth or a timeout";
const SENTINEL: &str =
    "sentinel or width clamp: names an unknown or saturated value and bounds nothing";
const OPTIONAL_ATTRIBUTE: &str = "optional filter or specification attribute whose absence is the document's own state, not a growth bound";
const PROTOCOL_VALUE: &str = "protocol-derived value; the specification citation is in the crate or module docs rather than on the item";
const SERIALISED_CONFIG_FALLBACK: &str =
    "value used only when a serialised config omits a field (#4560); every preset states it";
const NAMED_RTP_PRESET: &str = "documented value of the RTP send pacer's core preset, named only by `PacerConfig::for_rtp_profile` (a second preset of the same type, so it cannot be a `for_profile` body); the caller replaces it with `with_drift_rebase_interval` (#5019)";
const DEVICE_FACT: &str = "device fact named by a per-device constructor, not a deployment limit: EN 50221 §A.4 fixes no poll, grace, retry or settle value; the CXD2099 settle came from a manual live test, not from the driver measuring the bridge (#4766, #4560)";

const fn library(name: &'static str) -> Crate {
    Crate {
        name,
        app_paths: &[],
        allow: &[],
    }
}

pub const TABLE: &[Crate] = &[
    Crate {
        name: "broadcast-bitstream",
        app_paths: &[],
        allow: &[
            (
                "src/av1/sequence.rs",
                "const UVLC_ESCAPE: u32 = u32::MAX;",
                "AV1 spec 4.10.3: uvlc() escape value (1 << 32) - 1, a coded constant",
            ),
            (
                "src/ac4_dsi.rs",
                "pub const UNKNOWN_BITRATE_PRECISION: u32 = u32::MAX;",
                "ETSI TS 103 190-2 §E.7.1 Table E.7: the special value 0xFFFFFFFF of bit_rate_precision means the precision is unknown, a coded constant",
            ),
            (
                "src/aac_asc.rs",
                "const STACK_ASC_MAX: usize = 64;",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/h262.rs",
                "const SEQUENCE_SECTION_MAX: usize = 256;",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/hdr10plus.rs",
                "const MAX_WINDOWS: usize = 3;",
                WIRE_FIELD,
            ),
            (
                "src/rfc6381.rs",
                "const AVC1_CODEC_STRING_CAPACITY: usize = 12;",
                ALLOCATION_HINT,
            ),
            (
                "src/rfc6381.rs",
                "const VVC1_CODEC_STRING_CAPACITY: usize = 24;",
                ALLOCATION_HINT,
            ),
            (
                "src/rfc6381.rs",
                "const MP4A_CODEC_STRING_CAPACITY: usize = 16;",
                ALLOCATION_HINT,
            ),
            (
                "src/rfc6381.rs",
                "const HVC1_CODEC_STRING_CAPACITY: usize = 48;",
                ALLOCATION_HINT,
            ),
            (
                "src/slice_header.rs",
                "const SLICE_TYPE_MAX: u64 = 9;",
                WIRE_FIELD,
            ),
            (
                "src/sps.rs",
                "const VPS_NUM_LAYER_SETS_MINUS1_MAX: u64 = 1023;",
                WIRE_FIELD,
            ),
            (
                "src/sps.rs",
                "const SCALING_COEF_NUM_MAX: u32 = 64;",
                WIRE_FIELD,
            ),
            (
                "src/sps/avc.rs",
                "pub(crate) max_num_reorder_frames: Option<u32>,",
                WIRE_FIELD,
            ),
            (
                "src/sps/avc.rs",
                "pub(crate) max_dec_frame_buffering: Option<u32>,",
                WIRE_FIELD,
            ),
        ],
    },
    library("broadcast-codec"),
    Crate {
        name: "broadcast-common",
        app_paths: &[],
        allow: &[
            ("src/bcd.rs", "const MAX_DIGIT: u64 = 9;", WIRE_FIELD),
            (
                "src/time.rs",
                "const MAX_DURATION_HOUR: u64 = 99;",
                WIRE_FIELD,
            ),
        ],
    },
    Crate {
        name: "broadcast-net",
        app_paths: &[],
        allow: &[
            (
                "src/abr.rs",
                "pub max_bandwidth: Option<Bandwidth>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/abr.rs",
                "pub max_height: Option<u32>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/backoff.rs",
                "const MAX_ATTEMPT_INDEX: u32 = 30;",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/backoff.rs",
                "pub const MAX_FLOOR: Duration = Duration::new(MAX_FLOOR_SECS, 0);",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/backoff.rs",
                "const MAX_FLOOR_SECS: u64 = u64::MAX / NANOS_PER_SEC;",
                ALGORITHMIC_BOUND,
            ),
        ],
    },
    Crate {
        name: "broadcast-core",
        app_paths: &[],
        allow: &[
            ("src/len.rs", "u64::MAX", SENTINEL),
            (
                "src/timescale.rs",
                "u64::try_from(scaled).unwrap_or(if scaled < 0 { 0 } else { u64::MAX })",
                SENTINEL,
            ),
            (
                "src/wire.rs",
                "const I24_MAX: u32 = u32::MAX >> (I24_SIGN_SHIFT + 1);",
                WIRE_FIELD,
            ),
        ],
    },
    Crate {
        name: "broadcast-matroska",
        app_paths: &[],
        allow: &[(
            "src/matroska/statistics.rs",
            "const MAX_FRACTION_DIGITS: u32 = 9;",
            WIRE_FIELD,
        )],
    },
    library("broadcast-auth"),
    Crate {
        name: "dvb-si",
        app_paths: &[],
        allow: &[
            (
                "src/carousel/biop/ior.rs",
                "const MAX_ENTRIES_PREALLOC: usize = 16;",
                ALLOCATION_HINT,
            ),
            (
                "src/carousel/biop/ior.rs",
                "const MAX_COMPONENT_PREALLOC: usize = 8;",
                ALLOCATION_HINT,
            ),
            (
                "src/carousel/biop/message.rs",
                "const MAX_NAME_PREALLOC: usize = 4;",
                ALLOCATION_HINT,
            ),
            (
                "src/carousel/biop/message.rs",
                "const MAX_ENTRIES_PREALLOC: usize = 16;",
                ALLOCATION_HINT,
            ),
            (
                "src/carousel/biop/message.rs",
                "const MAX_BINDINGS_PREALLOC: usize = 256;",
                ALLOCATION_HINT,
            ),
            (
                "src/carousel/biop/message.rs",
                "const MAX_EVENT_PREALLOC: usize = 64;",
                ALLOCATION_HINT,
            ),
            (
                "src/carousel/biop/message.rs",
                "const MAX_MODULE_TAPS_PREALLOC: usize = 8;",
                ALLOCATION_HINT,
            ),
            (
                "src/carousel/messages.rs",
                "const MAX_PREALLOC: usize = 256;",
                ALLOCATION_HINT,
            ),
            (
                "src/descriptors/china_caption_service.rs",
                "const MAX_SERVICES: usize = 31;",
                WIRE_FIELD,
            ),
            (
                "src/descriptors/extension/dts_hd.rs",
                "const MAX_NUM_ASSETS: usize = 7;",
                WIRE_FIELD,
            ),
            (
                "src/descriptors/local_time_offset.rs",
                "const MAX_OFFSET_HOURS: u64 = 99;",
                WIRE_FIELD,
            ),
            (
                "src/descriptors/mpeg2_ext_hevc.rs",
                "pub max_bit_rate: Option<u32>,",
                WIRE_FIELD,
            ),
            (
                "src/descriptors/tuwa_avs3_video.rs",
                "const MAX_REFS: usize = 127;",
                WIRE_FIELD,
            ),
            (
                "src/mux.rs",
                "const MIN_SECTION_INTERVAL_NANOS: u128 = 25_000_000;",
                PROTOCOL_VALUE,
            ),
        ],
    },
    Crate {
        name: "dvb-t2mi",
        app_paths: &[],
        allow: &[],
    },
    Crate {
        name: "dvb-bbframe",
        app_paths: &[],
        allow: &[("src/pump.rs", "const MAX_PLPS: usize = 256;", WIRE_FIELD)],
    },
    Crate {
        name: "dvb-conformance",
        app_paths: &[],
        allow: &[
            (
                "src/lib.rs",
                "const DEFAULT_PMT_MAX_INTERVAL_MS: u64 = 500;",
                PROTOCOL_VALUE,
            ),
            (
                "src/lib.rs",
                "const DEFAULT_PCR_REPETITION_LIMIT_MS: u64 = 100;",
                PROTOCOL_VALUE,
            ),
            (
                "src/lib.rs",
                "const DEFAULT_UNREFERENCED_PID_PERIOD_MS: u64 = 500;",
                PROTOCOL_VALUE,
            ),
            (
                "src/repetition.rs",
                "tdt_max: Duration::from_secs(30),",
                PROTOCOL_VALUE,
            ),
            (
                "src/repetition.rs",
                "tot_max: Duration::from_secs(30),",
                PROTOCOL_VALUE,
            ),
            (
                "src/repetition.rs",
                "other_tables_max: Duration::from_secs(10),",
                PROTOCOL_VALUE,
            ),
            (
                "src/rules.rs",
                "pub const PCR_DISCONTINUITY_LIMIT: Duration = Duration::from_millis(100);",
                PROTOCOL_VALUE,
            ),
            (
                "src/rules.rs",
                "pub const PTS_REPETITION_LIMIT: Duration = Duration::from_millis(700);",
                PROTOCOL_VALUE,
            ),
        ],
    },
    Crate {
        name: "media-doctor",
        app_paths: &[],
        allow: &[],
    },
    Crate {
        name: "scte35-splice",
        app_paths: &[],
        allow: &[
            (
                "src/descriptors/audio.rs",
                "const AUDIO_COUNT_MAX: usize = 15;",
                WIRE_FIELD,
            ),
            (
                "src/descriptors/dtmf.rs",
                "const DTMF_COUNT_MAX: usize = 7;",
                WIRE_FIELD,
            ),
            (
                "src/section.rs",
                "const SECTION_LENGTH_MAX: usize = 4093;",
                WIRE_FIELD,
            ),
        ],
    },
    library("dvb-stream"),
    library("mpeg-pes"),
    Crate {
        name: "broadcast-subtitle",
        app_paths: &[],
        allow: &[],
    },
    Crate {
        name: "dvb-subtitle",
        app_paths: &[],
        allow: &[(
            "src/segments/disparity_signalling.rs",
            "const MAX_SUBREGIONS: usize = 4;",
            WIRE_FIELD,
        )],
    },
    Crate {
        name: "mpeg-ps",
        app_paths: &[],
        allow: &[(
            "src/program_stream_map.rs",
            "const MAP_LENGTH_MAX: usize = 1018;",
            WIRE_FIELD,
        )],
    },
    library("scte104"),
    Crate {
        name: "cc-data",
        app_paths: &[],
        allow: &[
            (
                "src/cc_data.rs",
                "const MAX_CC_COUNT: usize = 31;",
                WIRE_FIELD,
            ),
            (
                "src/decode/cea708.rs",
                "const MAX_WINDOW_ROWS: usize = 12;",
                WIRE_FIELD,
            ),
            (
                "src/decode/cea708.rs",
                "const MAX_WINDOW_COLS: usize = 42;",
                WIRE_FIELD,
            ),
        ],
    },
    library("dvb-ci"),
    library("st291"),
    library("ule"),
    library("dvb-simulcrypt"),
    library("dvb-vbi"),
    Crate {
        name: "rmt-flute",
        app_paths: &[],
        allow: &[("src/lct.rs", "const CCI_WORDS_MAX: usize = 4;", WIRE_FIELD)],
    },
    Crate {
        name: "dvb-ci-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/transport.rs",
                "pub const MAX_SPDU_LEN: usize = 65_535 - 1;",
                WIRE_FIELD,
            ),
            (
                "src/transport.rs",
                "const HOST_POLL_INTERVAL: Duration = Duration::from_millis(100);",
                DEVICE_FACT,
            ),
            (
                "src/driver.rs",
                "const HOST_SLOT_READY_GRACE: Duration = Duration::from_secs(12);",
                DEVICE_FACT,
            ),
            (
                "src/driver.rs",
                "const HOST_SLOT_RETRY: Duration = Duration::from_millis(250);",
                DEVICE_FACT,
            ),
            (
                "src/linux.rs",
                "pub const CXD2099_RESET_SETTLE: Duration = Duration::from_millis(3000);",
                DEVICE_FACT,
            ),
            (
                "src/linux.rs",
                "const LINUX_TORN_PACKET_TIMEOUT: Duration = Duration::from_secs(2);",
                DEVICE_FACT,
            ),
        ],
    },
    Crate {
        name: "timed-metadata",
        app_paths: &[],
        allow: &[("src/convert/emsg.rs", "pub fn new(", SPEC_MODEL_NEW)],
    },
    Crate {
        name: "mpeg-ts",
        app_paths: &[],
        allow: &[
            ("src/unit.rs", "pub const fn new(", FORMAT_OPTIONS),
            (
                "src/owned.rs",
                "pub const MAX_PAYLOAD_LEN: usize = TS_PACKET_SIZE - 4;",
                WIRE_FIELD,
            ),
            (
                "src/ts.rs",
                "const MAX_SECTION_SIZE: usize = 4098;",
                WIRE_FIELD,
            ),
        ],
    },
    Crate {
        name: "ts-remux",
        app_paths: &[],
        allow: &[("src/config.rs", "pub fn new(", STREAM_IDENTITY)],
    },
    Crate {
        name: "transmux",
        app_paths: &[],
        allow: &[
            ("src/ll_dash.rs", "u64::MAX", SENTINEL),
            (
                "src/ll_hls.rs",
                "Self::Idle => (0, 0, u64::MAX, 0),",
                SENTINEL,
            ),
            (
                "src/matroska_demux.rs",
                "len: config.total_len.unwrap_or(u64::MAX),",
                SENTINEL,
            ),
            (
                "src/ts_demux/live.rs",
                "broadcast_bitstream::nal::pps_pic_parameter_set_id(nal_codec_of(codec), nal).unwrap_or(u64::MAX)",
                SENTINEL,
            ),
            (
                "src/ts_hls.rs",
                "idr_wait: Option<crate::segment_cut::IdrWait>,",
                OPTIONAL_ATTRIBUTE,
            ),
            ("src/ts_mux.rs", "const TIELESS: u32 = u32::MAX;", SENTINEL),
            (
                "src/ts_mux/pacing.rs",
                "pub(super) const PCR_INTERVAL_MS: u64 = 40;",
                PROTOCOL_VALUE,
            ),
        ],
    },
    Crate {
        name: "rtsp-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/io.rs",
                "pub(crate) const PROFILE: broadcast_core::Profile = broadcast_core::Profile::Server;",
                ADAPTER_ENGINE_PRESET,
            ),
            (
                "src/client.rs",
                "session_timeout: Option<u64>,",
                PROTOCOL_VALUE,
            ),
            (
                "src/server.rs",
                "session_timeout: Option<Duration>,",
                PROTOCOL_VALUE,
            ),
            (
                "src/server_config.rs",
                "pub session_timeout: Option<core::time::Duration>,",
                PROTOCOL_VALUE,
            ),
            (
                "src/auto/version.rs",
                "const PROBE_TIMEOUT: core::time::Duration = core::time::Duration::from_secs(2);",
                RTSP_PROBE_PRESET,
            ),
            (
                "src/auto/version.rs",
                "pub const fn new(",
                RTSP_SETTINGS_NEW,
            ),
        ],
    },
    Crate {
        name: "rtmp-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/io.rs",
                "const PROFILE: Profile = Profile::Server;",
                ADAPTER_ENGINE_PRESET,
            ),
            (
                "src/flv/enhanced.rs",
                "pub fn new(channel_count: u8, order: ChannelOrder) -> Self {",
                WIRE_FIELD,
            ),
            (
                "src/flv/enhanced.rs",
                "pub max_fall: Option<f64>,",
                WIRE_FIELD,
            ),
            (
                "src/flv/enhanced.rs",
                "pub max_cll: Option<f64>,",
                WIRE_FIELD,
            ),
        ],
    },
    Crate {
        name: "srt-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/io.rs",
                "pub const MAX_MAX_DATAGRAM: usize = 65_535;",
                PROTOCOL_VALUE,
            ),
            (
                "src/link.rs",
                "const DEFAULT_SEK_LEN: usize = 16;",
                PROTOCOL_VALUE,
            ),
        ],
    },
    Crate {
        name: "rtp-packet",
        app_paths: &[],
        allow: &[(
            "src/payload/av3a.rs",
            "pub const DEFAULT_CLOCK_RATE: u32 = 90_000;",
            PROTOCOL_VALUE,
        )],
    },
    library("st12-1"),
    library("st337"),
    Crate {
        name: "rdd29",
        app_paths: &[],
        allow: &[("src/plex.rs", "u64::MAX", ALGORITHMIC_BOUND)],
    },
    library("st377-1"),
    Crate {
        name: "hls-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/server/continuation.rs",
                "pub const MAX_MEDIA_SEQUENCE_OFFSET: u64 = u64::MAX - u32::MAX as u64;",
                SENTINEL,
            ),
            (
                "src/server/engine/mod.rs",
                "const UNDRAINED: u64 = u64::MAX;",
                SENTINEL,
            ),
        ],
    },
    Crate {
        name: "dash-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/timing/clock.rs",
                "pub fn new(resync: Duration, allow_downgrade: bool) -> Self {",
                PER_CALL_ARGUMENT,
            ),
            (
                "src/address/plan.rs",
                "const UNBOUNDED_COUNT: u64 = u64::MAX / 2;",
                SENTINEL,
            ),
            (
                "src/address/plan.rs",
                "pub time_shift_buffer_depth: Option<Duration>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/client/engine/live.rs",
                "const MAX_LANE_STEPS: usize = 8;",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/mpd/list.rs",
                "const DEFAULT_EARLIEST_RESOLUTION_SECONDS: f64 = 60.0;",
                "ISO/IEC 23009-1:2026 5.3.2.6.2 defines this schema default; the MPD may override it.",
            ),
            (
                "src/timing/live_edge.rs",
                "const UNBOUNDED_COUNT: u64 = u64::MAX / 2;",
                SENTINEL,
            ),
        ],
    },
    Crate {
        name: "media-plane",
        app_paths: &[],
        allow: &[],
    },
    Crate {
        name: "ttml-subtitle",
        app_paths: &[],
        allow: &[
            (
                "src/time.rs",
                "const CLOCK_TIME_PARTS_MAX: usize = 4;",
                WIRE_FIELD,
            ),
            (
                "src/time.rs",
                "const WALLCLOCK_PARTS_MAX: usize = 3;",
                WIRE_FIELD,
            ),
        ],
    },
    Crate {
        name: "broadcast-hls",
        app_paths: &[],
        allow: &[
            (
                "src/lib/attributes.rs",
                "pub(super) const WHOLE_SECONDS_CAST_LIMIT: f64 = 9_007_199_254_740_992.0; // 2^53",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/seq.rs",
                "pub const MAX: PartIndex = PartIndex(u32::MAX);",
                ALGORITHMIC_BOUND,
            ),
        ],
    },
    Crate {
        name: "broadcast-cpix",
        app_paths: &[],
        allow: &[
            (
                "src/model.rs",
                "pub max_pixels: Option<u64>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_fps: Option<u64>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_channels: Option<u64>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_bitrate: Option<u64>,",
                OPTIONAL_ATTRIBUTE,
            ),
        ],
    },
    Crate {
        name: "broadcast-dash",
        app_paths: &[],
        allow: &[
            (
                "src/model.rs",
                "pub max_duration: Option<u64>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_playout_rate: Option<f64>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_width: Option<u32>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_bandwidth: Option<u32>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_height: Option<u32>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_frame_rate: Option<String>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_difference: Option<u32>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_segment_duration: Option<Duration>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/model.rs",
                "pub max_subsegment_duration: Option<Duration>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/template.rs",
                "pub const MAX_FORMAT_WIDTH: usize = 20;",
                WIRE_FIELD,
            ),
        ],
    },
    Crate {
        name: "broadcast-loudness",
        app_paths: &[],
        allow: &[(
            "src/loudness_meter.rs",
            "pub const MAX_SAMPLE_RATE: u32 = 768_000;",
            ALGORITHMIC_BOUND,
        )],
    },
    Crate {
        name: "buffering-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/config.rs",
                "pub(crate) const MIN_WINDOW_INTERVALS: u64 = 2;",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/config.rs",
                "const SERDE_TRACK_SILENCE_TIMEOUT: Duration = Duration::from_secs(3);",
                SERIALISED_CONFIG_FALLBACK,
            ),
            (
                "src/config.rs",
                "const SERDE_GRANULARITY_HOLD: Duration = Duration::from_secs(30);",
                SERIALISED_CONFIG_FALLBACK,
            ),
            (
                "src/config.rs",
                "const SERDE_GRANULARITY_DECAY: Duration = Duration::from_secs(30);",
                SERIALISED_CONFIG_FALLBACK,
            ),
            ("src/events.rs", "pub const OVER_MAX: u32 = 5;", WIRE_FIELD),
            (
                "src/time.rs",
                "pub const MAX_DIFFERENCE_ERROR: Duration = Duration::from_nanos(NANOS_PER_MICRO - 1);",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/pacer/clock.rs",
                ".unwrap_or(Instant::from_nanos(u64::MAX))",
                SENTINEL,
            ),
            (
                "src/pacer/clock.rs",
                "pub const RTP_DRIFT_REBASE_INTERVAL: Duration = Duration::from_secs(2);",
                NAMED_RTP_PRESET,
            ),
            (
                "src/pacer/clock.rs",
                "pub const RTP_LATENCY_BUDGET: Duration = Duration::from_millis(500);",
                NAMED_RTP_PRESET,
            ),
        ],
    },
    Crate {
        name: "broadcast-client",
        app_paths: &[],
        allow: &[
            (
                "src/buffer.rs",
                "const PENDING_TRACK_KEY: u32 = u32::MAX;",
                SENTINEL,
            ),
            (
                "src/buffer.rs",
                "u64::try_from(v).unwrap_or(if v < 0 { 0 } else { u64::MAX })",
                SENTINEL,
            ),
            (
                "src/source/dash.rs",
                "const MAX_ADVANCE_ROUNDS: usize = 64;",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/source/fetch/retry.rs",
                "let secs = value.parse::<u64>().unwrap_or(u64::MAX);",
                SENTINEL,
            ),
            (
                "src/udp.rs",
                "pub const MAX_REORDER_PACKETS: usize = 8_192;",
                PROTOCOL_VALUE,
            ),
        ],
    },
    library("dvb-csa"),
    Crate {
        name: "dvb-mabr",
        app_paths: &[],
        allow: &[(
            "src/gateway.rs",
            "pub session_idle_timeout: Option<u64>,",
            OPTIONAL_ATTRIBUTE,
        )],
    },
    library("atsc3-route"),
    Crate {
        name: "st2022",
        app_paths: &[],
        allow: &[(
            "src/header.rs",
            "pub const MAX_TICKS: u32 = u32::MAX;",
            WIRE_FIELD,
        )],
    },
    Crate {
        name: "rist-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/arq/mod.rs",
                "receiver_buffer: Duration::from_millis(1000),",
                PROTOCOL_VALUE,
            ),
            (
                "src/arq/mod.rs",
                "reorder_section: Duration::from_millis(70),",
                PROTOCOL_VALUE,
            ),
            (
                "src/arq/mod.rs",
                "recovery_rtt_min: Duration::from_millis(5),",
                PROTOCOL_VALUE,
            ),
            (
                "src/arq/mod.rs",
                "recovery_rtt_max: Duration::from_millis(500),",
                PROTOCOL_VALUE,
            ),
        ],
    },
    Crate {
        name: "webrtc-runtime",
        app_paths: &[],
        allow: &[],
    },
    Crate {
        name: "caption-convert",
        app_paths: &[],
        allow: &[(
            "src/text.rs",
            "const MAX_ENTITY_LEN: usize = 4;",
            ALGORITHMIC_BOUND,
        )],
    },
    library("compliance-probe"),
    Crate {
        name: "ssai-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/decision.rs",
                "pub playout_limit: Option<f64>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/playlist.rs",
                "pub playout_limit: Option<f64>,",
                OPTIONAL_ATTRIBUTE,
            ),
            (
                "src/playlist.rs",
                "const EXACT_INT_LIMIT: f64 = 9_007_199_254_740_992.0;",
                ALGORITHMIC_BOUND,
            ),
        ],
    },
    library("playout-runtime"),
    library("container-probe"),
    Crate {
        name: "broadcast-smooth",
        app_paths: &[],
        allow: &[
            (
                "src/manifest.rs",
                "pub const DEFAULT_MAJOR_VERSION: u32 = 2;",
                PROTOCOL_VALUE,
            ),
            (
                "src/manifest.rs",
                "pub dvr_window_length: Option<u64>,",
                OPTIONAL_ATTRIBUTE,
            ),
        ],
    },
    library("smooth-runtime"),
    Crate {
        name: "dvr-runtime",
        app_paths: &[],
        allow: &[
            (
                "src/lib.rs",
                "pub const MAX_ARCHIVE_NAME_LEN: usize = 255;",
                ALGORITHMIC_BOUND,
            ),
            (
                "src/fs/index.rs",
                "const COARSEST_TIME_STEP: Duration = Duration::from_secs(2);",
                PROTOCOL_VALUE,
            ),
            (
                "src/fs/index.rs",
                ".range(..=(seq, PeriodNum::new(u32::MAX)))",
                SENTINEL,
            ),
        ],
    },
    Crate {
        name: "isobmff",
        app_paths: &[],
        allow: &[
            (
                "src/alac.rs",
                "pub const fn new(bit_depth: u8, num_channels: u8, sample_rate: u32) -> Self {",
                SPEC_MODEL_NEW,
            ),
            ("src/avs3_audio.rs", "pub fn new(", SPEC_MODEL_NEW),
            (
                "src/alac.rs",
                "const DEFAULT_FRAME_LENGTH: u32 = 4096;",
                PROTOCOL_VALUE,
            ),
            ("src/coverage.rs", ".unwrap_or(u32::MAX);", SENTINEL),
            (
                "src/dts_uhd.rs",
                "const MAX_PAYLOAD_BASE: u32 = 2048;",
                WIRE_FIELD,
            ),
            (
                "src/dvb_file.rs",
                "max_sample_inaccuracy: Option<u32>,",
                WIRE_FIELD,
            ),
            (
                "src/dvb_file.rs",
                "max_timing_inaccuracy: Option<u32>,",
                WIRE_FIELD,
            ),
            (
                "src/flac.rs",
                "other.map_or(u64::MAX, |b| b.block_type as u64),",
                SENTINEL,
            ),
            (
                "src/item_writer.rs",
                "const NARROW_PROPERTY_LIMIT: usize = 127;",
                WIRE_FIELD,
            ),
            (
                "src/mp4esds/mod.rs",
                "const MAX_DESCRIPTOR_SIZE: usize = 268_435_455;",
                WIRE_FIELD,
            ),
            (
                "src/mp4esds/mod.rs",
                "const MAX_VARINT_BYTES: usize = 4;",
                WIRE_FIELD,
            ),
            (
                "src/reader/fragment_scan.rs",
                "let total = self.config.total_len.unwrap_or(u64::MAX);",
                SENTINEL,
            ),
            (
                "src/reader/fragment_scan.rs",
                ".or(self.config.total_len.map(|_| u64::MAX))",
                WIRE_FIELD,
            ),
            ("src/reader/track.rs", ".unwrap_or(usize::MAX);", SENTINEL),
            (
                "src/sample_groups/mod.rs",
                "const MAX_CSP_LEN: usize = 4;",
                WIRE_FIELD,
            ),
            (
                "src/sample_table.rs",
                "let limit = self.file_len.unwrap_or(u64::MAX);",
                SENTINEL,
            ),
            (
                "src/sample_table.rs",
                ".map_or(u64::MAX, |next| u64::from(next.first_chunk));",
                SENTINEL,
            ),
            ("src/segments.rs", ".unwrap_or(usize::MAX),", SENTINEL),
            (
                "src/visual_ext.rs",
                "max_luminance_value: Option<u32>,",
                WIRE_FIELD,
            ),
        ],
    },
    library("isobmff-tokio"),
];

/// Limit structs that have no `for_profile` preset yet: `(crate, struct,
/// reason)`. Later phases of #4766 shrink the list; it never grows.
pub const PRESET_EXEMPT: &[(&str, &str, &str)] = &[
    (
        "rtsp-runtime",
        "Rtsp2ServerTimings",
        "protocol timings that are the same on every profile: the one named preset has the values of RFC 7826 §10.3 and §10.4",
    ),
    (
        "rtsp-runtime",
        "Rtsp2Timings",
        "a protocol timing that is the same on every profile: its one named preset is the value of RFC 7826 §10.4",
    ),
    (
        "dvb-ci-runtime",
        "DriverBounds",
        "device facts, not deployment sizes: named per-device constructors exempt it from Profile presets (#4766, #4560)",
    ),
    (
        "dvb-ci-runtime",
        "CiDataTimings",
        "device facts, not deployment sizes: named per-device constructors exempt it from Profile presets (#4766, #4560)",
    ),
    (
        "dvb-ci-runtime",
        "StackBounds",
        "device facts, not deployment sizes: named per-device constructors exempt it from Profile presets (#4766, #4560)",
    ),
    (
        "dvb-ci-runtime",
        "TransportBounds",
        "device facts, not deployment sizes: named per-device constructors exempt it from Profile presets (#4766, #4560)",
    ),
];

#[cfg(test)]
mod device_fact_reason_tests {
    #[test]
    fn cxd2099_settle_provenance_is_a_manual_live_test() {
        assert!(super::DEVICE_FACT.contains("manual live test"));
        assert!(!super::DEVICE_FACT.contains("driver measures"));
    }
}
