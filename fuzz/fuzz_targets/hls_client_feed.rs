#![no_main]

use hls_runtime::client::{Action, HlsClient, ResourceId};
use libfuzzer_sys::fuzz_target;

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

const PLAYLIST_URL: &str = "http://origin/live/stream.m3u8";
const MAX_ROUNDS: usize = 16;
const MAX_ACTIONS_PER_ROUND: usize = 64;
const SPLIT_SEED: usize = 3;

fuzz_target!(|data: &[u8]| {
    let mut client = HlsClient::new(hls_runtime::client::HlsClientConfig::new(
        url::Url::parse(PLAYLIST_URL).expect("URL"),
        core::num::NonZeroUsize::MAX,
        transmux::TsDemuxLimits::new(
            core::num::NonZeroUsize::new(1 << 20).unwrap(),
            256 << 10,
            1 << 20,
            256 << 10,
            1 << 20,
        ),
        test_harness::limits::hls(),
        hls_runtime::client::ClientBounds {
            max_pending_keyed_bytes: 1 << 20,
            max_pending_demux_bytes: 1 << 20,
            max_pending_errors: 64,
            max_init_slots: 8,
            max_init_bytes: 1 << 20,
            max_reported_diagnostics: 64,
            max_reload_wait: core::time::Duration::from_secs(60),
            reload_divisor: core::num::NonZeroU32::MIN.saturating_add(1),
            demux_feed_bytes: core::num::NonZeroUsize::MIN.saturating_add(4095),
            max_outstanding_resource_fetches: core::num::NonZeroUsize::MIN.saturating_add(31),
            max_segment_failures: 8,
            max_playlist_failures: 8,
        },
        isobmff_limits::base(),
    ));
    let mut rest = data;
    for round in 0..MAX_ROUNDS {
        let cut = rest.len() / (SPLIT_SEED + round % 3).max(1);
        let (chunk, tail) = rest.split_at(cut.max(rest.len().min(1)));
        rest = tail;
        let _ = client.on_playlist(chunk);
        for _ in 0..MAX_ACTIONS_PER_ROUND {
            match client.poll() {
                Some(Action::FetchResource { id, .. }) => {
                    let body = rest.get(..rest.len().min(4096)).unwrap_or(&[]);
                    let _ = match id {
                        ResourceId::Init | ResourceId::Part { .. } | ResourceId::Segment { .. } => {
                            client.on_resource(id, body)
                        }
                        _ => Ok(()),
                    };
                }
                Some(Action::FetchKey { id, .. }) => {
                    let _ = client.on_key(id, &rest[..rest.len().min(16)]);
                }
                Some(_) => {}
                None => break,
            }
        }
        while client.next_output().is_some() {}
    }
});
