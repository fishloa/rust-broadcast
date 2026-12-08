#![cfg(feature = "std")]

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_hls::MediaPlaylist;
use bytes::Bytes;
use hls_runtime::server::{
    BlockingQuery, DEFAULT_TRACK_ID, HlsBody, HlsOrigin, HlsOriginConfig, HlsRequest,
};
use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{PartEntry, SegmentEntry, SegmentWriter, Trunk};
use timed_metadata::TimeAnchor;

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
    let writer = trunk.segment_writer().expect("writer");
    (trunk, writer)
}

fn origin(trunk: &Arc<Trunk>) -> HlsOrigin {
    HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500)),
    )
    .expect("origin")
}

fn seg(writer: &SegmentWriter, seq: u32, secs: f64, discontinuous: bool) {
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(vec![seq as u8; 8]),
            SegmentSeq::new(seq),
            Duration::from_secs_f64(secs),
            Instant::from_nanos(0),
            discontinuous,
        ))
        .expect("publish");
}

fn part(writer: &SegmentWriter, seg_no: u32, idx: u32) {
    writer.publish_part(PartEntry::new(
        Bytes::from(vec![idx as u8; 4]),
        SegmentSeq::new(seg_no),
        broadcast_hls::PartIndex::new(idx),
        Duration::from_millis(500),
        idx == 0,
    ));
}

fn patient() -> (Instant, AwaitPolicy) {
    (
        Instant::from_nanos(1),
        AwaitPolicy::new(Instant::from_nanos(60_000_000_000)),
    )
}

fn playlist_text(origin: &HlsOrigin) -> String {
    let (now, policy) = patient();
    match origin.resolve(
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
        now,
        policy,
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected playlist, got {other:?}"),
    }
}

fn expected_pdt(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .unwrap()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

#[test]
fn anchor_and_starts_present_pdt_on_every_segment() {
    let (trunk, writer) = trunk_with();
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    writer.note_segment_start(
        SegmentSeq::new(1),
        timed_metadata::MediaTime::from_90khz_ticks(0),
    );
    writer.note_segment_start(
        SegmentSeq::new(2),
        timed_metadata::MediaTime::from_90khz_ticks(4_000_000),
    );
    seg(&writer, 1, 4.0, false);
    seg(&writer, 2, 4.0, false);
    let body = playlist_text(&origin);
    let pdt1 = expected_pdt(1_000_000_000_000);
    let pdt2 = expected_pdt(1_000_000_000_000i64 + 4_000_000i64 * 1000 / 90_000);
    assert!(
        body.contains(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt1}\n")),
        "body: {body}"
    );
    assert!(
        body.contains(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt2}\n")),
        "body: {body}"
    );
}

#[test]
fn open_segment_pdt_precedes_first_part() {
    let (trunk, writer) = trunk_with();
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    writer.note_segment_start(
        SegmentSeq::new(1),
        timed_metadata::MediaTime::from_90khz_ticks(0),
    );
    writer.note_segment_start(
        SegmentSeq::new(2),
        timed_metadata::MediaTime::from_90khz_ticks(4_000_000),
    );
    seg(&writer, 1, 4.0, false);
    part(&writer, 2, 0);
    let body = playlist_text(&origin);
    let pdt2 = expected_pdt(1_000_000_000_000i64 + 4_000_000i64 * 1000 / 90_000);
    let pdt_idx = body
        .find(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt2}"))
        .expect("pdt present");
    let part_idx = body.find("#EXT-X-PART:").expect("part present");
    assert!(pdt_idx < part_idx, "body: {body}");
}

#[test]
fn anchor_absent_no_pdt_anywhere() {
    let (trunk, writer) = trunk_with();
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    writer.note_segment_start(
        SegmentSeq::new(1),
        timed_metadata::MediaTime::from_90khz_ticks(0),
    );
    writer.note_segment_start(
        SegmentSeq::new(2),
        timed_metadata::MediaTime::from_90khz_ticks(4_000_000),
    );
    seg(&writer, 1, 4.0, false);
    seg(&writer, 2, 4.0, false);
    let body = playlist_text(&origin);
    assert!(!body.contains("PROGRAM-DATE-TIME"), "body: {body}");
}

#[test]
fn anchor_present_one_unknown_start_others_have_pdt() {
    let (trunk, writer) = trunk_with();
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    writer.note_segment_start(
        SegmentSeq::new(1),
        timed_metadata::MediaTime::from_90khz_ticks(0),
    );
    // seq 2 unknown
    seg(&writer, 1, 4.0, false);
    seg(&writer, 2, 4.0, false);
    let body = playlist_text(&origin);
    let pdt1 = expected_pdt(1_000_000_000_000);
    assert!(
        body.contains(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt1}\n")),
        "body: {body}"
    );
    // seq2's expected pdt should be absent
    let pdt2 = expected_pdt(1_000_000_000_000i64 + 4_000_000i64 * 1000 / 90_000);
    assert!(
        !body.contains(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt2}")),
        "body: {body}"
    );
}

#[test]
fn discontinuity_sequence_zero_on_fresh_live_playlist() {
    let (trunk, writer) = trunk_with();
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    seg(&writer, 1, 4.0, false);
    let body = playlist_text(&origin);
    assert!(
        body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:0\n"),
        "body: {body}"
    );
}

#[test]
fn discontinuity_sequence_zero_on_iframe_playlist() {
    // use origin_fmp4 style
    let (trunk, writer) = {
        let t = Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(64))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let w = t.segment_writer().expect("writer");
        (t, w)
    };
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
            test_harness::isobmff_limits(),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500)),
    )
    .expect("origin");
    let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
    origin.set_init(Bytes::from(init));
    for i in 0..3u32 {
        let bytes = test_fixtures::read(&format!("hls/cmaf-fmp4/index{}.m4s", i));
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(bytes),
                SegmentSeq::new(i + 1),
                Duration::from_secs(1),
                Instant::from_nanos(0),
                false,
            ))
            .expect("publish");
    }
    let (now, policy) = patient();
    let resp = origin.resolve(
        HlsRequest::IFramePlaylist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
            media_playlist_name: "media.m3u8".to_string(),
        },
        now,
        policy,
    );
    let body = match resp {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected iframe playlist, got {other:?}"),
    };
    assert!(
        body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:0\n"),
        "body: {body}"
    );
}

#[test]
fn discontinuity_sequence_nonzero_after_window_slide_with_discontinuity() {
    let (trunk, writer) = trunk_with();
    // window capacity 4
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    seg(&writer, 1, 4.0, false);
    seg(&writer, 2, 4.0, true); // discontinuous
    seg(&writer, 3, 4.0, false);
    seg(&writer, 4, 4.0, false);
    seg(&writer, 5, 4.0, false);
    seg(&writer, 6, 4.0, false);
    let body = playlist_text(&origin);
    assert!(
        body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1\n"),
        "body: {body}"
    );
}

#[test]
fn parse_serialize_byte_stability_of_origin_output() {
    let (trunk, writer) = trunk_with();
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    writer.note_segment_start(
        SegmentSeq::new(1),
        timed_metadata::MediaTime::from_90khz_ticks(0),
    );
    writer.note_segment_start(
        SegmentSeq::new(2),
        timed_metadata::MediaTime::from_90khz_ticks(4_000_000),
    );
    seg(&writer, 1, 4.0, false);
    seg(&writer, 2, 4.0, false);
    let body = playlist_text(&origin);
    let parsed = MediaPlaylist::parse(&body, &test_harness::limits::hls()).expect("parse");
    let reserialized = parsed.to_m3u8().expect("serialize");
    assert_eq!(
        body, reserialized,
        "body:\n{body}\nreserialized:\n{reserialized}"
    );
}

const SEGMENT_PERIOD_90K: u64 = 360_000;
const ANCHOR_EPOCH_MS: i64 = 1_000_000_000_000;
const SEGMENT_PERIOD_MS: i64 = 4_000;

/// A playlist window holding more segments than the trunk's `event_capacity` keeps the
/// program date time of every segment: the start is read when the segment drains into the
/// window, not from the bounded `segment_starts` table at render time.
#[test]
fn pdt_survives_a_window_larger_than_the_event_capacity() {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(2))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("writer");
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: ANCHOR_EPOCH_MS,
    });
    let origin = origin(&trunk);
    origin.set_init(vec![0xAAu8; 8]);
    for n in 1..=4u32 {
        let start = u64::from(n - 1) * SEGMENT_PERIOD_90K;
        writer.note_segment_start(
            SegmentSeq::new(n),
            timed_metadata::MediaTime::from_90khz_ticks(start),
        );
        seg(&writer, n, 4.0, false);
        let _ = playlist_text(&origin);
    }
    let body = playlist_text(&origin);
    for n in 0..4i64 {
        let pdt = expected_pdt(ANCHOR_EPOCH_MS + n * SEGMENT_PERIOD_MS);
        assert!(
            body.contains(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n")),
            "segment {} lost its program date time: {body}",
            n + 1
        );
    }
}
