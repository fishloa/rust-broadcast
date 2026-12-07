#![no_main]

use broadcast_net::failures::Failure;
use hls_runtime::client::{Action, FailedFetch, HlsClient, ResourceId};
use libfuzzer_sys::fuzz_target;

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

const PLAYLIST_URL: &str = "http://origin/live/stream.m3u8";
const MAX_ROUNDS: usize = 16;
const MAX_ACTIONS_PER_ROUND: usize = 64;
const SPLIT_SEED: usize = 3;
const FAILURE_KINDS: u8 = 4;
const SERVER_ERROR: u16 = 503;

fn failure_of(selector: u8) -> Failure {
    match selector % FAILURE_KINDS {
        0 => Failure::Status(SERVER_ERROR),
        1 => Failure::Transport,
        2 => Failure::Timeout,
        _ => Failure::TooLarge,
    }
}

fuzz_target!(|data: &[u8]| {
    let mut client = HlsClient::new(
        hls_runtime::client::HlsClientConfig::new(
            url::Url::parse(PLAYLIST_URL).expect("URL"),
            transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_unit_bytes(core::num::NonZeroUsize::new(1 << 20).unwrap())
                .with_max_probe_backlog_bytes(256 << 10)
                .with_max_probe_backlog_total_bytes(1 << 20)
                .with_max_unattributed_bytes(256 << 10)
                .with_max_degraded_events(1 << 20)
                .with_max_programs(512)
                .with_max_es_pids(2048)
                .with_max_pes_total_bytes(64 << 20)
                .with_damaged_units(transmux::UnitLossPolicy::Drop),
            test_harness::limits::hls(),
            hls_runtime::client::ClientBounds::for_profile(broadcast_core::Profile::Headend)
                .with_max_pending_keyed_bytes(1 << 20)
                .with_max_pending_demux_bytes(1 << 20)
                .with_max_pending_errors(64)
                .with_max_init_slots(8)
                .with_max_init_bytes(1 << 20)
                .with_max_reported_diagnostics(64)
                .with_max_reload_wait(core::time::Duration::from_secs(60))
                .with_reload_divisor(core::num::NonZeroU32::MIN.saturating_add(1))
                .with_demux_feed_bytes(core::num::NonZeroUsize::MIN.saturating_add(4095))
                .with_max_outstanding_resource_fetches(
                    core::num::NonZeroUsize::MIN.saturating_add(31),
                )
                .with_max_segment_failures(8)
                .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
                    core::num::NonZeroU32::new(8).unwrap(),
                )),
            isobmff_limits::base(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );
    let mut rest = data;
    for round in 0..MAX_ROUNDS {
        let cut = rest.len() / (SPLIT_SEED + round % 3).max(1);
        let (chunk, tail) = rest.split_at(cut.max(rest.len().min(1)));
        rest = tail;
        if chunk.first().is_some_and(|b| b % 5 == 0) {
            let _ = client.on_failure(FailedFetch::Playlist, failure_of(chunk[0] / 5));
        }
        let _ = client.on_playlist(chunk);
        for _ in 0..MAX_ACTIONS_PER_ROUND {
            match client.poll() {
                Some(Action::FetchResource { id, .. }) => {
                    let body = rest.get(..rest.len().min(4096)).unwrap_or(&[]);
                    if body.first().is_some_and(|b| b % 3 == 0) {
                        let _ =
                            client.on_failure(FailedFetch::Resource(id), failure_of(body[0] / 3));
                        continue;
                    }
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
