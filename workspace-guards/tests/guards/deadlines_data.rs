//! Per-crate data for the `deadlines` guard. The scope is the crates that
//! carry a host clock as `broadcast_core::stage::Instant` and arm timers
//! from it; a crate that gains an `Instant` input gets a line here in the same
//! change. Every `ALLOW` entry is line-pinned with its reason.

use crate::deadlines::{ClockCrate, Crate};

pub const CLOCK_TABLE: &[ClockCrate] = &[
    ClockCrate {
        name: "dvb-ci-runtime",
        allow: &[
            (
                "src/bin/ci-probe.rs",
                145,
                "Timestamp::now",
                "a CLI owns its wall clock when passing one into the sans-IO driver",
            ),
            (
                "src/bin/ci-probe.rs",
                167,
                "Instant::now",
                "CLI readiness timeout; application glue, not an engine deadline",
            ),
            (
                "src/bin/ci-probe.rs",
                169,
                "Instant::now",
                "CLI readiness timeout; application glue, not an engine deadline",
            ),
            (
                "src/bin/ci-probe.rs",
                189,
                "Instant::now",
                "CLI readiness timeout; application glue, not an engine deadline",
            ),
            (
                "src/bin/ci-probe.rs",
                192,
                "Instant::now",
                "CLI readiness timeout; application glue, not an engine deadline",
            ),
            (
                "src/driver.rs",
                91,
                "Instant::now",
                "default source of the optional with_clock override; a test injects its own",
            ),
            (
                "src/linux.rs",
                608,
                "Instant::now",
                "blocking device I/O deadline in the Linux adapter; no sans-IO caller is available",
            ),
            (
                "src/linux.rs",
                609,
                "Instant::now",
                "blocking device I/O deadline in the Linux adapter; no sans-IO caller is available",
            ),
        ],
    },
    ClockCrate {
        name: "media-plane",
        allow: &[
            (
                "src/trunk.rs",
                2810,
                "Instant::now",
                "publish_segment is a blocking API by design; the caller has no clock argument",
            ),
            (
                "src/trunk.rs",
                2841,
                "Instant::now",
                "publish_segment is a blocking API by design; the caller has no clock argument",
            ),
        ],
    },
];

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
