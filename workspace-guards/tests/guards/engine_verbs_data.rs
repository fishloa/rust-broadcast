//! Per-crate data for the `engine_verbs` guard (docs/ENGINES.md, #5315).
//!
//! Every entry is line-pinned with its reason and cites #5315. The contract engines
//! (`rtsp-runtime/src/v2`) have no entries: they already follow the rule. The older engines keep
//! their signatures until they move to the contract.

use crate::engine_verbs::Allow;

pub const ALLOW: &[Allow] = &[
    Allow {
        crate_name: "rtsp-runtime",
        path: "src/v2/server/mod.rs",
        line: 341,
        needle: "on_closed",
        reason: "#5315: the v2::Server result is only ServerError::UnknownConnection (an unknown connection id), not a refusal of the closed connection (docs/ENGINES.md rule 3)",
    },
    Allow {
        crate_name: "rtsp-runtime",
        path: "src/client.rs",
        line: 448,
        needle: "on_deadline",
        reason: "#5315: the RTSP 1.0 ClientSession is an older engine; its on_deadline returns the request bytes to write and the error of the session. It keeps its API (source compatible) until it moves to the contract",
    },
    Allow {
        crate_name: "webrtc-runtime",
        path: "src/media/transport.rs",
        line: 1694,
        needle: "on_deadline",
        reason: "#5315: the older WebRTC media transport is not on the contract yet; its on_deadline returns the MediaEvents of the deadline",
    },
];
