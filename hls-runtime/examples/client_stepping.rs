//! Drive the sans-IO LL-HLS **client** engine (`hls_runtime::client`)
//! against a canned Media Playlist — no socket, no real network. The
//! playlist text itself comes from this crate's own origin engine
//! ([`hls_runtime::server::HlsOrigin`]), so it is guaranteed
//! well-formed LL-HLS syntax (the exact symmetric counterpart
//! `MediaPlaylist::parse` is written against) rather than hand-typed text
//! that could drift from what the parser actually accepts.
//!
//! # Usage
//!
//! ```bash
//! cargo run --features server --example client_stepping -p hls-runtime
//! ```

use std::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_hls::PartIndex;
use hls_runtime::client::{Action, HlsClient};
use hls_runtime::server::{
    BlockingQuery, DEFAULT_TRACK_ID, HlsBody, HlsOrigin, HlsOriginConfig, HlsRequest,
};
use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{PartEntry, SegmentEntry, Trunk, TrunkConfig, TrunkLimits};
use url::Url;

/// This client's bounds for classic-TS segments: no PES ceiling, 4 MiB of
/// probe backlog per PID, 64 MiB across PIDs, 4 MiB for unclaimed PIDs.
const TS_LIMITS: transmux::TsDemuxLimits =
    transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(4 << 20)
        .with_max_probe_backlog_total_bytes(64 << 20)
        .with_max_unattributed_bytes(4 << 20)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);

const PLAYLIST_URL: &str = "http://origin/live/media.m3u8";

/// Builds a small, valid canned Media Playlist: one closed segment plus an
/// open segment with one part already landed — enough to exercise an init
/// fetch, a part fetch, a preload-hint prefetch, and (since this crate's own
/// renderer defaults `CAN-BLOCK-RELOAD=YES`) a Blocking Playlist Reload for
/// the next request.
fn canned_playlist() -> String {
    let trunk = Trunk::new(TrunkConfig::new(
        TrunkLimits::for_profile(broadcast_core::Profile::Headend)
            .with_timed_capacity(test_harness::values::nz(16))
            .with_sparse_capacity(test_harness::values::nz(4))
            .with_segment_capacity(test_harness::values::nz(8))
            .with_event_capacity(test_harness::values::nz(4))
            .with_part_capacity(test_harness::values::nz(16))
            .with_waiter_capacity(test_harness::values::nz(1024))
            .with_handover_log_capacity(test_harness::values::nz(32))
            .with_track_change_log_capacity(test_harness::values::nz(1024))
            .with_stall_ingest_max_wait(std::time::Duration::from_secs(30)),
    ));
    let writer = trunk
        .segment_writer()
        .expect("first (and only) segment writer");
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            std::sync::Arc::clone(&trunk),
            Duration::from_secs(1),
            test_harness::values::nz(4),
            7,
            isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500)),
    )
    .expect("valid configuration");
    origin.set_init(vec![0xAA; 32]);

    writer.publish_part(PartEntry::new(
        vec![0x01; 16],
        SegmentSeq::new(1),
        PartIndex::new(0),
        Duration::from_millis(500),
        true,
    ));
    writer
        .publish_segment(SegmentEntry::new(
            vec![0x02; 32],
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .unwrap();
    writer.publish_part(PartEntry::new(
        vec![0x03; 16],
        SegmentSeq::new(2),
        PartIndex::new(0),
        Duration::from_millis(500),
        true,
    ));

    match origin.resolve(
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
        Instant::from_nanos(0),
        AwaitPolicy::new(Instant::from_nanos(0)),
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    }
}

fn main() {
    let playlist = canned_playlist();
    println!("--- canned media.m3u8 ---\n{playlist}");

    let mut client = HlsClient::new(
        hls_runtime::client::HlsClientConfig::new(
            Url::parse(PLAYLIST_URL).expect("playlist URL"),
            TS_LIMITS,
            broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_playlist_bytes(4 << 20)
                .with_max_segments(1_000_000)
                .with_max_segment_bytes(64 << 20),
            bounds(),
            isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );

    // The client always seeds a plain (non-blocking) GET first — it hasn't
    // seen a playlist yet, so it doesn't know the origin supports blocking
    // reload.
    match client.poll() {
        Some(Action::FetchPlaylist(request)) => {
            let url = request.url;
            let blocking = request.blocking;
            let skip = request.skip;
            assert_eq!(url.as_str(), PLAYLIST_URL);
            assert!(blocking.is_none());
            assert!(!skip);
            println!("action: FetchPlaylist {{ url: {url:?}, blocking: None }}");
        }
        other => panic!("expected the seeded FetchPlaylist, got {other:?}"),
    }

    // Feed the canned playlist in response to that (imagined) GET — no HTTP
    // client is ever involved.
    client
        .on_playlist(playlist.as_bytes())
        .expect("the canned playlist parses");

    // Drain every action the client now wants performed: the closed
    // segment's bytes, the open segment's landed part, the init segment
    // (from `#EXT-X-MAP`), the preload-hinted next part, and finally a
    // Blocking Playlist Reload naming the next Media Sequence Number/part.
    let mut saw_blocking_reload = false;
    while let Some(action) = client.poll() {
        match &action {
            Action::FetchResource { id, url, .. } => {
                println!("action: FetchResource {{ id: {id:?}, url: {url:?} }}");
            }
            Action::FetchPlaylist(request) => match request {
                _ if request.blocking.is_some() => {
                    println!(
                        "action: FetchPlaylist {{ url: {:?}, blocking: {:?} }}  <- blocking reload",
                        request.url, request.blocking
                    );
                    saw_blocking_reload = true;
                }
                _ => {
                    println!(
                        "action: FetchPlaylist {{ url: {:?}, blocking: None }}",
                        request.url
                    );
                }
            },
            Action::Wait(wait) => println!("action: Wait({wait:?})"),
            // `Action` is `#[non_exhaustive]` — a future variant is simply
            // not printed by this demo, not a compile break.
            _ => {}
        }
    }
    assert!(
        saw_blocking_reload,
        "this crate's own origin renderer defaults CAN-BLOCK-RELOAD=YES, so the \
         next reload the client schedules must be a blocking one"
    );
}

fn bounds() -> hls_runtime::client::ClientBounds {
    use core::num::{NonZeroU32, NonZeroUsize};
    const BYTES_64_MIB: usize = 64 * 1024 * 1024;
    hls_runtime::client::ClientBounds::for_profile(broadcast_core::Profile::Headend)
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

fn isobmff_limits() -> isobmff::Limits {
    isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(1 << 20)
        .with_max_samples_per_track(1 << 20)
        .with_max_sample_bytes(1 << 20)
        .with_max_fragment_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 20)
        .with_max_items(1 << 12)
        .with_max_properties(1 << 12)
        .with_max_references(1 << 12)
        .with_max_fragment_samples(1 << 20)
        .with_max_item_ranges(1 << 12)
        .with_max_zero_width_trun_samples(1 << 16)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(1 << 20)
        .with_max_mdat_ranges_per_fragment(1 << 10)
        .with_max_top_level_boxes(1 << 16)
}
