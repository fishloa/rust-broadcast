//! The #4795 sweep: public items of the binary-support crates with no
//! consumer outside their crate, plus helpers that need a single home.

/// One deleted public item. The declaration is the exact line from the source
/// so a rename or a partial revert is caught.
pub struct Dead {
    pub declaration: &'static str,
    pub crates: &'static [&'static str],
}

pub const DEAD: &[Dead] = &[
    Dead {
        declaration: "pub fn with_max_queued_packets_per_input(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_max_displacement(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_startup_wait(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_pre_resolve_packets(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_max_burst_packets(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_max_programmes(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_si_gate_capacity(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_max_si_queue_packets(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_pcr_max_interval(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_max_pending_reports(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_max_report_keys(",
        crates: &["ts-remux"],
    },
    Dead {
        declaration: "pub fn with_max_conns(",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub fn with_io_timeout(",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub fn with_accept_error_backoff(",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub fn with_conformance_keys(",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub const PLUGINS:",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub struct DeclaredStream {",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub struct St0601Decoder;",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub struct CheckHlsArgs {",
        crates: &["media-doctor"],
    },
    Dead {
        declaration: "pub struct CheckDashArgs {",
        crates: &["media-doctor"],
    },
];

/// Small test helpers and their one home file within `media-doctor`.
pub const DUPLICATE_HOME: &[(&str, &str)] = &[
    ("make_pes_packet", "codec_common.rs"),
    ("build_pat_pmt_ts", "codec_common.rs"),
    ("build_pmt_ts_on_pid", "codec_common.rs"),
];
