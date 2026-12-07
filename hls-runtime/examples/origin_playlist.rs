//! Drive the sans-IO LL-HLS **origin** engine (`hls_runtime::server`)
//! with zero IO: publish synthetic init/segment/part bytes into a
//! [`Trunk`], then render playlists and resolve resources through
//! [`HlsOrigin`]'s [`ServedEgress`] impl exactly as an HTTP adapter would —
//! no socket, no clock, no async runtime.
//!
//! A real pipeline (a segmenter feeding a `TrunkWriter`) would publish real
//! encoded media; here the bytes are synthetic placeholders, since this
//! example is about the origin engine's *decision logic* (blocking-reload/
//! part availability, playlist rendering), not encoding.
//!
//! # Usage
//!
//! ```bash
//! cargo run --features server --example origin_playlist -p hls-runtime
//! ```

use std::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_hls::PartIndex;
use hls_runtime::server::{
    BlockingQuery, DEFAULT_TRACK_ID, HlsBody, HlsOrigin, HlsOriginConfig, HlsRequest,
    master_playlist_m3u8,
};
use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{PartEntry, SegmentEntry, Trunk, TrunkConfig, TrunkLimits};

/// Target full-segment duration, in seconds.
const TARGET_DURATION: Duration = Duration::from_secs(1);
/// LL-HLS part target, in milliseconds.
const PART_TARGET: Duration = Duration::from_millis(500);
/// Rolling window depth: full segments this origin advertises in a
/// rendered playlist.
const WINDOW_SEGMENTS: usize = 4;

/// Every call in this example is a plain, non-blocking `resolve` — no
/// request here ever needs to wait, so `now`/`await_policy` are nominal
/// zero values throughout.
fn resolve(origin: &HlsOrigin, request: HlsRequest) -> EgressResponse<HlsBody> {
    origin.resolve(
        request,
        Instant::from_nanos(0),
        AwaitPolicy::new(Instant::from_nanos(0)),
    )
}

fn main() {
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
            TARGET_DURATION,
            test_harness::values::nz(WINDOW_SEGMENTS),
            7,
            isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(PART_TARGET),
    )
    .expect("valid configuration");
    origin.set_init(vec![0xAA; 32]);

    // Segment 1 closes with two parts.
    writer.publish_part(PartEntry::new(
        vec![0x01; 16],
        SegmentSeq::new(1),
        PartIndex::new(0),
        Duration::from_millis(500),
        true,
    ));
    writer.publish_part(PartEntry::new(
        vec![0x02; 16],
        SegmentSeq::new(1),
        PartIndex::new(1),
        Duration::from_millis(500),
        false,
    ));
    writer
        .publish_segment(SegmentEntry::new(
            vec![0x03; 32],
            SegmentSeq::new(1),
            Duration::from_secs(1),
            Instant::from_nanos(0),
            false,
        ))
        .unwrap();

    // Segment 2 is still open, with only its first part landed so far.
    writer.publish_part(PartEntry::new(
        vec![0x04; 16],
        SegmentSeq::new(2),
        PartIndex::new(0),
        Duration::from_millis(500),
        true,
    ));

    println!("--- master.m3u8 ---");
    match master_playlist_m3u8("media.m3u8", 5_000_000) {
        Ok(master) => println!("{master}"),
        Err(e) => println!("master playlist render failed: {e}"),
    }

    println!("--- media.m3u8 ---");
    match resolve(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => println!("{m}"),
        other => panic!("expected Ready(Playlist), got {other:?}"),
    }

    // A plain (non-blocking) request is Ready immediately.
    let outcome = resolve(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    );
    assert!(matches!(
        outcome,
        EgressResponse::Ready {
            body: HlsBody::Playlist(_),
            ..
        }
    ));
    println!("resolve(Playlist, no query)     -> Ready");

    // A blocking-reload request for a segment that hasn't closed yet: with
    // `await_policy`'s deadline already at `now`, this immediately reports
    // the awaited condition has run out of patience rather than serving a
    // fabricated Ready.
    let outcome = resolve(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            // Segment 2 is the in-progress one, so msn=3 is the next segment
            // that has not closed. Keep this within
            // `ABUSE_MSN_FUTURE_BOUND` (live edge + 2) — a larger value is
            // rejected outright as abuse and never reaches the Await path
            // this block is demonstrating.
            query: BlockingQuery {
                hls_msn: Some(3),
                hls_part: None,
                hls_skip: None,
                hls_primary: None,
            },
        },
    );
    assert_eq!(outcome, EgressResponse::NotFound);
    println!("resolve(Playlist, _HLS_msn=3)   -> NotFound (Await's patience already expired)");

    // A `_HLS_msn` unreasonably far beyond the live edge is rejected outright
    // (RFC 8216bis §6.2.5.2 abuse prevention) rather than ever Await-ing.
    let outcome = resolve(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_msn: Some(999),
                hls_part: None,
                hls_skip: None,
                hls_primary: None,
            },
        },
    );
    assert!(matches!(outcome, EgressResponse::BadRequest { .. }));
    println!("resolve(Playlist, _HLS_msn=999) -> BadRequest (abuse bound)");

    // `Resource`: the init segment and the closed segment are Ready...
    match resolve(
        &origin,
        HlsRequest::Resource {
            name: "init-1.mp4".to_string(),
        },
    ) {
        EgressResponse::Ready { .. } => println!("resolve(Resource, init-1.mp4)     -> Ready"),
        other => panic!("expected Ready, got {other:?}"),
    }
    match resolve(
        &origin,
        HlsRequest::Resource {
            name: "seg-1-1.m4s".to_string(),
        },
    ) {
        EgressResponse::Ready { .. } => println!("resolve(Resource, seg-1-1.m4s)    -> Ready"),
        other => panic!("expected Ready, got {other:?}"),
    }
    // ...a live part of the still-open segment is Ready too...
    match resolve(
        &origin,
        HlsRequest::Resource {
            name: "part-1-2.0.m4s".to_string(),
        },
    ) {
        EgressResponse::Ready { .. } => println!("resolve(Resource, part-1-2.0.m4s) -> Ready"),
        other => panic!("expected Ready, got {other:?}"),
    }
    // ...a preload-hinted part not yet produced reports NotFound once this
    // call's `await_policy` has already expired (a real HTTP adapter would
    // instead give it a real deadline and block on `Trunk::listen()`)...
    match resolve(
        &origin,
        HlsRequest::Resource {
            name: "part-1-2.1.m4s".to_string(),
        },
    ) {
        EgressResponse::NotFound => {
            println!(
                "resolve(Resource, part-1-2.1.m4s) -> NotFound (Await's patience already expired)"
            )
        }
        other => panic!("expected NotFound, got {other:?}"),
    }
    // ...and an unrecognised filename is a plain 404.
    match resolve(
        &origin,
        HlsRequest::Resource {
            name: "nope.txt".to_string(),
        },
    ) {
        EgressResponse::NotFound => println!("resolve(Resource, nope.txt)       -> NotFound"),
        other => panic!("expected NotFound, got {other:?}"),
    }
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
