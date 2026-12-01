//! Per-crate data for the `deadlines` guard. The scope is the crates that
//! carry a host clock as `broadcast_core::stage::Instant` and arm timers
//! from it; a crate that gains an `Instant` input gets a line here in the same
//! change. Every `ALLOW` entry is line-pinned with its reason.

use crate::deadlines::Crate;

pub const TABLE: &[Crate] = &[
    Crate {
        name: "broadcast-client",
        allow: &[],
    },
    Crate {
        name: "media-plane",
        allow: &[],
    },
    Crate {
        name: "srt-runtime",
        allow: &[],
    },
];
