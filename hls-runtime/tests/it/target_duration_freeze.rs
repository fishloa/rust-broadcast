#![cfg(feature = "std")]

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use hls_runtime::server::{DEFAULT_TRACK_ID, HlsBody, HlsOrigin, HlsOriginConfig, HlsRequest};
use media_plane::ServedEgress;
use media_plane::egress::{AwaitPolicy, EgressResponse};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, SegmentWriter, Trunk};

use test_harness::values::nz;
fn trunk_with() -> (Arc<Trunk>, SegmentWriter) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("first segment writer");
    (trunk, writer)
}

fn origin(trunk: &Arc<Trunk>) -> HlsOrigin {
    HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(trunk),
            core::time::Duration::from_secs(1),
            nz(8),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000),
    )
    .expect("origin builds")
}

fn publish(w: &SegmentWriter, seq: u32, secs: u64) {
    w.publish_segment(SegmentEntry::new(
        Bytes::from(vec![seq as u8; 8]),
        SegmentSeq::new(seq),
        Duration::from_secs(secs),
        Instant::from_nanos(0),
        false,
    ))
    .expect("monotonic sequence number");
}

fn playlist(origin: &HlsOrigin) -> String {
    let (now, policy) = (
        Instant::from_nanos(1),
        AwaitPolicy::new(Instant::from_nanos(60_000_000_000)),
    );
    match origin.resolve(
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: hls_runtime::server::BlockingQuery::default(),
        },
        now,
        policy,
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected a playlist, got {other:?}"),
    }
}

fn target_duration(body: &str) -> u32 {
    body.lines()
        .find_map(|l| l.strip_prefix("#EXT-X-TARGETDURATION:"))
        .expect("target duration")
        .parse()
        .expect("integer")
}

#[test]
fn target_duration_is_frozen_after_first_publication() {
    let (trunk, w) = trunk_with();
    let o = origin(&trunk);
    publish(&w, 1, 2);
    let first = playlist(&o);
    assert_eq!(target_duration(&first), 2);
    publish(&w, 2, 4);
    let second = playlist(&o);
    assert_eq!(
        target_duration(&second),
        2,
        "EXT-X-TARGETDURATION must not change once published: {second}"
    );
}

#[test]
fn longer_later_segment_is_counted_not_readvertised() {
    let (trunk, w) = trunk_with();
    let o = origin(&trunk);
    publish(&w, 1, 1);
    let first = playlist(&o);
    assert_eq!(target_duration(&first), 1);
    assert_eq!(o.target_duration_violations(), 0);
    publish(&w, 2, 2);
    let second = playlist(&o);
    assert_eq!(
        target_duration(&second),
        1,
        "EXT-X-TARGETDURATION must stay frozen: {second}"
    );
    assert_eq!(
        o.target_duration_violations(),
        1,
        "a 2x-longer later segment must be counted as a conformance degradation"
    );
}
