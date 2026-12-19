//! Per-crate data for the `live_deliver_flagged` guard (#5053): the live
//! applications that ingest MPEG-TS must deliver a damaged unit flagged
//! (`UnitLossPolicy::DeliverFlagged`), never `Drop` (the strict choice that
//! stays with media-doctor, dvb-conformance / compliance-probe, the fuzz
//! targets and the differential sweep).

use crate::live_deliver_flagged::Crate;

pub const TABLE: &[Crate] = &[
    Crate {
        name: "multimux",
        allow: &[],
    },
    Crate {
        name: "hls-runtime",
        allow: &[],
    },
    Crate {
        name: "broadcast-client",
        // `src/test_support.rs` is a test-only module: the guard scans the
        // non-test source only, so its helper defaults are not in scope.
        allow: &[],
    },
    Crate {
        name: "media-plane",
        // `examples/` only uses the live default now; the library has no TS
        // demux limits of its own.
        allow: &[],
    },
];
