//! The caller-supplied limits and bounds the client suites build their clients with.

use core::num::{NonZeroU32, NonZeroUsize};
use core::time::Duration;

use broadcast_hls::limits::Limits;
use hls_runtime::client::ClientBounds;

const BYTES_64_MIB: usize = 64 * 1024 * 1024;
const PENDING_ERRORS: usize = 256;
const INIT_SLOTS: usize = 64;
const REPORTED_DIAGNOSTICS: usize = 4096;
const RELOAD_WAIT: Duration = Duration::from_secs(60);
const RELOAD_DIVISOR: u32 = 2;
const FEED_BYTES: usize = 64 * 1024;

pub fn limits() -> Limits {
    test_harness::limits::hls()
}

pub fn bounds() -> ClientBounds {
    ClientBounds {
        max_pending_keyed_bytes: BYTES_64_MIB,
        max_pending_demux_bytes: BYTES_64_MIB,
        max_pending_errors: PENDING_ERRORS,
        max_init_slots: INIT_SLOTS,
        max_init_bytes: BYTES_64_MIB,
        max_reported_diagnostics: REPORTED_DIAGNOSTICS,
        max_reload_wait: RELOAD_WAIT,
        reload_divisor: NonZeroU32::new(RELOAD_DIVISOR).expect("non-zero"),
        demux_feed_bytes: NonZeroUsize::new(FEED_BYTES).expect("non-zero"),
        max_outstanding_resource_fetches: NonZeroUsize::new(32).expect("non-zero"),
        max_segment_failures: 8,
        max_playlist_failures: broadcast_net::backoff::RetryLimit::AtMost(
            core::num::NonZeroU32::new(8).unwrap(),
        ),
    }
}
