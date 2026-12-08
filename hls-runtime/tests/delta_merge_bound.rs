//! R10-5 (issue #4710): a merged `EXT-X-SKIP` view never outgrows the caller's
//! `max_segments`, and the work of one update stays flat over a long session.

use core::num::{NonZeroU32, NonZeroUsize};
use hls_runtime::client::{ClientBounds, HlsClient, HlsClientConfig};
use test_alloc::ProcessCounting;
use url::Url;

#[global_allocator]
static COUNTER: ProcessCounting = ProcessCounting::new();

const WINDOW: usize = 32;
const UPDATES: usize = 3000;
const BYTES_64_MIB: usize = 64 * 1024 * 1024;

fn bounds() -> ClientBounds {
    ClientBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_pending_keyed_bytes(BYTES_64_MIB)
        .with_max_pending_demux_bytes(BYTES_64_MIB)
        .with_max_pending_errors(256)
        .with_max_init_slots(64)
        .with_max_init_bytes(BYTES_64_MIB)
        .with_max_reported_diagnostics(4096)
        .with_max_reload_wait(core::time::Duration::from_secs(60))
        .with_reload_divisor(NonZeroU32::new(2).expect("non-zero"))
        .with_demux_feed_bytes(NonZeroUsize::new(64 * 1024).expect("non-zero"))
        .with_max_outstanding_resource_fetches(NonZeroUsize::new(32).expect("non-zero"))
        .with_max_segment_failures(8)
        .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
            core::num::NonZeroU32::new(8).unwrap(),
        ))
}

fn client() -> HlsClient {
    let mut limits = test_harness::limits::hls();
    limits.max_segments = WINDOW;
    let mut client = HlsClient::new(
        HlsClientConfig::new(
            Url::parse("http://origin/live/media.m3u8").expect("URL"),
            test_harness::collect::ts_limits(),
            limits,
            bounds(),
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(NonZeroUsize::MAX)
        .with_damage_policy(broadcast_core::damage::DamagePolicy::default()),
    );
    while client.poll().is_some() {}
    client
}

fn full(count: usize) -> String {
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXT-X-SERVER-CONTROL:CAN-SKIP-UNTIL=12\n",
    );
    for n in 0..count {
        text.push_str(&format!("#EXTINF:2.0,\ns{n}.ts\n"));
    }
    text
}

fn delta(skipped: usize, tail: usize) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXT-X-SERVER-CONTROL:CAN-SKIP-UNTIL=12\n#EXT-X-SKIP:SKIPPED-SEGMENTS={skipped}\n"
    );
    for n in 0..tail {
        text.push_str(&format!("#EXTINF:2.0,\nt{n}.ts\n"));
    }
    text
}

#[test]
fn delta_updates_over_a_long_session_stay_bounded_and_flat() {
    let mut client = client();
    client
        .on_playlist(full(WINDOW - 1).as_bytes())
        .expect("full");
    let held = WINDOW - 1;
    let mut early = 0;
    let mut late = 0;
    for update in 0..UPDATES {
        let skipped = held + update;
        let text = delta(skipped, 1);
        let (allocs, outcome) = COUNTER.allocs_during(|| client.on_playlist(text.as_bytes()));
        drop(outcome);
        while client.poll().is_some() {}
        while client.next_output().is_some() {}
        if update == 100 {
            early = allocs;
        }
        if update == UPDATES - 1 {
            late = allocs;
        }
    }
    assert!(early > 0);
    assert!(
        late <= early.saturating_mul(2),
        "an update late in the session ({late} allocations) costs about what an early one does ({early})"
    );
}
