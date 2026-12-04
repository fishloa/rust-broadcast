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
        "multimux-cli",
        "application crate (the multimux binary): holds the numbers it passes to the libraries",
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

const WIRE_FIELD: &str =
    "wire-format field maximum or counted range fixed by the format's syntax, not a policy limit";
const ALLOCATION_HINT: &str = "allocation hint only: the collection still grows to the parsed count, which the input length bounds";
const ALGORITHMIC_BOUND: &str = "algorithmic or arithmetic bound (overflow guard, loop termination, saturation or buffer sizing), not input-driven growth or a timeout";
const SENTINEL: &str =
    "sentinel or width clamp: names an unknown or saturated value and bounds nothing";
const OPTIONAL_ATTRIBUTE: &str = "optional filter or specification attribute whose absence is the document's own state, not a growth bound";
const PROTOCOL_VALUE: &str = "protocol-derived value; the specification citation is in the crate or module docs rather than on the item";
const OWNER_APPROVED_POLICY: &str = "implementation-defined timing policy of the controller, approved by the owner (docs/buffering-runtime/DESIGN.md); the numbers stay library defaults until the owner revisits them";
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
                "src/sps.rs",
                "max_num_reorder_frames: Option<u32>,",
                WIRE_FIELD,
            ),
            (
                "src/sps.rs",
                "max_dec_frame_buffering: Option<u32>,",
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
                "const DEFAULT_PCR_DISCONTINUITY_LIMIT_MS: u64 = 100;",
                PROTOCOL_VALUE,
            ),
            (
                "src/lib.rs",
                "const DEFAULT_PTS_REPETITION_LIMIT_MS: u64 = 700;",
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
    library("timed-metadata"),
    Crate {
        name: "mpeg-ts",
        app_paths: &[],
        allow: &[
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
        allow: &[],
    },
    Crate {
        name: "transmux",
        app_paths: &[],
        allow: &[
            ("src/ll_dash.rs", "u64::MAX", SENTINEL),
            ("src/ll_hls.rs", "u64::MAX", SENTINEL),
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
                "src/ts_demux.rs",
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
                "src/ts_mux.rs",
                "const PCR_INTERVAL_MS: u64 = 40;",
                PROTOCOL_VALUE,
            ),
        ],
    },
    Crate {
        name: "rtsp-runtime",
        app_paths: &[],
        allow: &[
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
        ],
    },
    library("rtmp-runtime"),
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
                "src/server/engine.rs",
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
                "const UNBOUNDED_COUNT: u64 = u64::MAX / 2;",
                SENTINEL,
            ),
            (
                "src/client/engine/live.rs",
                "const MAX_LANE_STEPS: usize = 8;",
                ALGORITHMIC_BOUND,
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
                "src/lib.rs",
                "const WHOLE_SECONDS_CAST_LIMIT: f64 = 9_007_199_254_740_992.0; // 2^53",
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
        name: "broadcast-dash",
        app_paths: &[],
        allow: &[
            (
                "src/model.rs",
                "pub max_playout_rate: Option<f64>,",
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
                "min_window: Duration::from_secs(2),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "interval: Duration::from_millis(500),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "outlier: Duration::from_millis(500),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "bucket: Duration::from_millis(10),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "hold: Duration::from_secs(60),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "decay: Duration::from_secs(60),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "min: Duration::from_millis(300),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "initial: Duration::from_millis(1_800),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "max: Duration::from_secs(3),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "margin: Duration::from_millis(100),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "max_step_down_per_s: Duration::from_millis(100),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "reprime_hold: Duration::from_secs(2),",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "pub const DEFAULT_TRACK_SILENCE_TIMEOUT: Duration = Duration::from_secs(3);",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "pub const DEFAULT_GRANULARITY_HOLD: Duration = Duration::from_secs(30);",
                OWNER_APPROVED_POLICY,
            ),
            (
                "src/config.rs",
                "pub const DEFAULT_GRANULARITY_DECAY: Duration = Duration::from_secs(30);",
                OWNER_APPROVED_POLICY,
            ),
            ("src/events.rs", "pub const OVER_MAX: u32 = 5;", WIRE_FIELD),
            (
                "src/time.rs",
                "pub const MAX_DIFFERENCE_ERROR: Duration = Duration::from_nanos(NANOS_PER_MICRO - 1);",
                ALGORITHMIC_BOUND,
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
        allow: &[(
            "src/lib.rs",
            "pub const MAX_ARCHIVE_NAME_LEN: usize = 255;",
            ALGORITHMIC_BOUND,
        )],
    },
    Crate {
        name: "isobmff",
        app_paths: &[],
        allow: &[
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
                "src/mp4esds.rs",
                "const MAX_DESCRIPTOR_SIZE: usize = 268_435_455;",
                WIRE_FIELD,
            ),
            (
                "src/mp4esds.rs",
                "const MAX_VARINT_BYTES: usize = 4;",
                WIRE_FIELD,
            ),
            (
                "src/reader.rs",
                "let total = self.config.total_len.unwrap_or(u64::MAX);",
                SENTINEL,
            ),
            (
                "src/reader.rs",
                ".or(self.config.total_len.map(|_| u64::MAX))",
                WIRE_FIELD,
            ),
            ("src/reader.rs", ".unwrap_or(usize::MAX);", SENTINEL),
            (
                "src/sample_groups.rs",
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
        "broadcast-auth",
        "AuthLimits",
        "#4766 phase 2: auth limits get a preset with the client crates",
    ),
    (
        "broadcast-auth",
        "DigestLimits",
        "#4766 phase 2: auth limits get a preset with the client crates",
    ),
    (
        "broadcast-client",
        "RtmpPlayBounds",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "SessionLimits",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "TsHttpTimings",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "TsHttpBounds",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "UdpReorderLimits",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "SrtTimings",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "SessionTimings",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "RetryBounds",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-client",
        "EngineBounds",
        "#4766 phase 2: broadcast-client Config::for_profile builds every client bound",
    ),
    (
        "broadcast-common",
        "XmlLimits",
        "#4766 phase 2: XML reading limits get a preset with the manifest crates",
    ),
    (
        "broadcast-dash",
        "Limits",
        "#4766 phase 2: manifest syntax limits get a preset with the DASH runtime",
    ),
    (
        "broadcast-hls",
        "Limits",
        "#4766 phase 2: playlist syntax limits get a preset with the HLS runtime",
    ),
    (
        "broadcast-matroska",
        "Limits",
        "#4766 phase 2: Matroska limits get a preset; FileStreamLimits takes the stage config until then",
    ),
    (
        "broadcast-smooth",
        "SmoothLimits",
        "#4766 phase 2: manifest syntax limits get a preset with the Smooth runtime",
    ),
    (
        "caption-convert",
        "TtmlLimits",
        "#4766 phase 2: caption conversion limits get a preset with ttml-subtitle",
    ),
    (
        "dash-runtime",
        "DashTimings",
        "#4766 phase 2: DASH client bounds get a preset with broadcast-client",
    ),
    (
        "dash-runtime",
        "DashBounds",
        "#4766 phase 2: DASH client bounds get a preset with broadcast-client",
    ),
    (
        "dash-runtime",
        "PullLimits",
        "#4766 phase 2: DASH client bounds get a preset with broadcast-client",
    ),
    (
        "dash-runtime",
        "DashifIngestLimits",
        "#4766 phase 2: DASH-IF ingest bounds get a preset with the server crates",
    ),
    (
        "dash-runtime",
        "AddressBounds",
        "#4766 phase 2: DASH client bounds get a preset with broadcast-client",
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
    (
        "dvr-runtime",
        "CacheLimits",
        "#4766 phase 2: DVR archive limits get a preset with the server crates",
    ),
    (
        "dvr-runtime",
        "RetentionLimits",
        "#4766 phase 2: DVR archive limits get a preset with the server crates",
    ),
    (
        "hls-runtime",
        "ClientBounds",
        "#4766 phase 2: HLS client bounds get a preset with broadcast-client",
    ),
    (
        "media-doctor",
        "WatchLimits",
        "#4766 phase 2: diagnostics limits get a preset with the probe crates",
    ),
    (
        "rtmp-runtime",
        "Amf0Limits",
        "#4766 phase 2: RTMP limits get a preset; FlvDemuxLimits states it until then",
    ),
    (
        "rtmp-runtime",
        "ChunkLimits",
        "#4766 phase 2: RTMP session limits get a preset with the client crates",
    ),
    (
        "rtmp-runtime",
        "ClientLimits",
        "#4766 phase 2: RTMP session limits get a preset with the client crates",
    ),
    (
        "rtmp-runtime",
        "ServerLimits",
        "#4766 phase 2: RTMP session limits get a preset with the client crates",
    ),
    (
        "rtsp-runtime",
        "RtspLimits",
        "#4766 phase 2: RTSP session limits get a preset with the client crates",
    ),
    (
        "srt-runtime",
        "ArqBounds",
        "#4766 phase 2: SRT bounds get a preset with the client crates",
    ),
    (
        "srt-runtime",
        "ReceiverBounds",
        "#4766 phase 2: SRT bounds get a preset with the client crates",
    ),
    (
        "srt-runtime",
        "SenderBounds",
        "#4766 phase 2: SRT bounds get a preset with the client crates",
    ),
    (
        "srt-runtime",
        "ListenerLimits",
        "#4766 phase 2: SRT bounds get a preset with the client crates",
    ),
    (
        "ssai-runtime",
        "SessionLimits",
        "#4766 phase 2: SSAI session limits get a preset with the server crates",
    ),
    (
        "ttml-subtitle",
        "FlattenLimits",
        "#4766 phase 2: timed-text limits get a preset with caption-convert",
    ),
    (
        "webrtc-runtime",
        "MediaTransportBounds",
        "#4766 phase 2: WHIP/WHEP bounds get a preset with the server crates",
    ),
    (
        "webrtc-runtime",
        "AuthBounds",
        "#4766 phase 2: WHIP/WHEP bounds get a preset with the server crates",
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
