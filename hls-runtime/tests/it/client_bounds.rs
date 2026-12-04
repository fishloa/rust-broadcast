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
        max_playlist_failures: 8,
    }
}

#[test]
fn committed_playlists_parse_under_the_embedded_client_preset() {
    use broadcast_core::Profile;
    use broadcast_hls::MediaPlaylist;

    let bounds = ClientBounds::for_profile(Profile::Embedded);
    let limits = Limits {
        max_playlist_bytes: bounds.max_init_bytes,
        max_segments: bounds.max_reported_diagnostics,
        max_segment_bytes: bounds.max_init_bytes,
    };
    for name in [
        "hls/valid.m3u8",
        "hls/reference-vod.m3u8",
        "hls/ts-hls/index.m3u8",
        "hls/real/bipbop-ts/gear1-video.m3u8",
    ] {
        let text = test_fixtures::read_to_string(name);
        MediaPlaylist::parse(&text, &limits)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}
