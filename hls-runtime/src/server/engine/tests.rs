use broadcast_core::timescale::Timescale;

const T90K: Timescale = broadcast_core::timescale!(90_000);
const TEST_MAX_MILLIHERTZ: u32 = 300_000;

#[test]
fn the_frame_rate_ceiling_is_the_callers() {
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(2, 6000, T90K, 29_999),
        None
    );
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(2, 6000, T90K, 30_000),
        Some(30_000)
    );
}

#[test]
fn a_segment_with_fewer_than_two_samples_has_no_measurable_frame_rate() {
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(1, 6000, T90K, TEST_MAX_MILLIHERTZ),
        None
    );
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(2, 6000, T90K, TEST_MAX_MILLIHERTZ),
        Some(30_000)
    );
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(2, 0, T90K, TEST_MAX_MILLIHERTZ),
        None
    );
}

#[test]
fn a_segment_with_broken_timing_does_not_yield_an_implausible_frame_rate() {
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(2, 1, T90K, TEST_MAX_MILLIHERTZ),
        None
    );
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(
            300,
            90_000,
            T90K,
            TEST_MAX_MILLIHERTZ
        ),
        Some(300_000)
    );
    assert_eq!(
        crate::server::engine::segment_frame_rate_millihertz(
            301,
            90_000,
            T90K,
            TEST_MAX_MILLIHERTZ
        ),
        None
    );
}

use crate::server::engine::*;
use media_plane::trunk::EventAnchor;
use std::time::{Duration, Instant};
use timed_metadata::{MediaTime, TimeAnchor};

use test_harness::values::nz;
/// A fresh `Trunk` sized generously for these tests, plus the one
/// `HlsOrigin` under test — `Fmp4` + low-latency, matching every
/// pre-#873 test in this module (regression guard).
fn make_origin() -> (Arc<Trunk>, HlsOrigin, media_plane::trunk::SegmentWriter) {
    make_origin_at(0)
}

fn make_origin_at(
    media_sequence_offset: u64,
) -> (Arc<Trunk>, HlsOrigin, media_plane::trunk::SegmentWriter) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("first segment writer");
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500))
        .with_media_sequence_offset(media_sequence_offset),
    )
    .expect("valid configuration");
    origin.set_init(vec![0xAAu8; 8]);
    (trunk, origin, writer)
}

/// #1159: the resource-naming functions take distinct id types, and every
/// argument lands in its own slot of the wire name. All six numbers differ
/// (track 3, instance 7, generation 4, sequence 5, part 2, offset 100), so
/// a swapped or misrouted argument changes the exact string.
#[test]
fn resource_names_place_every_distinct_id_in_its_own_slot() {
    let (_trunk, origin, _writer) = make_origin();
    let track = TrackId::new(3);
    assert_eq!(origin.instance(), 7);
    assert_eq!(
        origin.init_name(track, Generation::new(4)),
        "init-3-7-4.mp4"
    );
    assert_eq!(
        origin.segment_name(track, SegmentSeq::new(5), "m4s"),
        "seg-3-7-5.m4s"
    );
    assert_eq!(
        origin.part_name(track, SegmentSeq::new(5), PartIndex::new(2), "m4s"),
        "part-3-7-5.2.m4s"
    );

    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let offset = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            core::time::Duration::from_secs(4),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_media_sequence_offset(100),
    )
    .expect("valid configuration");
    assert_eq!(
        offset.segment_name(track, SegmentSeq::new(5), "m4s"),
        "seg-3-7-105.m4s",
        "the Media Sequence Number offset applies to the sequence slot only"
    );
    assert_eq!(
        offset.part_name(track, SegmentSeq::new(5), PartIndex::new(2), "m4s"),
        "part-3-7-105.2.m4s"
    );
    assert_eq!(
        offset.init_name(track, Generation::new(4)),
        "init-3-7-4.mp4",
        "the offset never touches the generation"
    );
}

fn seg(
    writer: &media_plane::trunk::SegmentWriter,
    seq: u32,
    duration: Duration,
    discontinuous: bool,
) {
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(vec![seq as u8; 8]),
            SegmentSeq::new(seq),
            duration,
            stage::Instant::from_nanos(0),
            discontinuous,
        ))
        .unwrap();
}

fn part(writer: &media_plane::trunk::SegmentWriter, seg_no: u32, idx: u32, independent: bool) {
    writer.publish_part(PartEntry::new(
        Bytes::from(vec![idx as u8; 4]),
        SegmentSeq::new(seg_no),
        PartIndex::new(idx),
        Duration::from_millis(500),
        independent,
    ));
}

fn resolve_now(origin: &HlsOrigin, request: HlsRequest) -> EgressResponse<HlsBody> {
    origin.resolve(
        request,
        stage::Instant::from_nanos(0),
        AwaitPolicy::new(stage::Instant::from_nanos(0)),
    )
}

// Audit 20 finding 52 (#2863): `max_cached_renders` bounds the per-stamp
// render cache; the one past the bound is rendered but not retained.
#[test]
fn render_cache_does_not_grow_past_max_cached_renders() {
    const RENDER_CACHE_BOUND: usize = 16;
    let (_trunk, origin, _writer) = make_origin();
    for i in 0..=RENDER_CACHE_BOUND {
        let key = RenderKey::Media {
            track_id: TrackId::new(i as u32 + 1),
            skip: None,
        };
        let rendered = origin
            .cached_render(key, || Ok(format!("playlist-{i}")))
            .expect("render");
        assert_eq!(rendered, format!("playlist-{i}"));
    }
    assert_eq!(
        locked(&origin.render_cache).entries.len(),
        RENDER_CACHE_BOUND,
        "the first {RENDER_CACHE_BOUND} renders are cached, the rest are not"
    );
}

/// A whole segment that has not closed yet is what an adapter asks about
/// after its own `NotFound`: the request is named as a streamable segment
/// of this instance, and its part names are the origin's own
/// `part-{track}-{instance}-{seq}.{idx}.{ext}` names. Any other resource
/// family -- including the I-frame one, whose bytes must stay the stored
/// bytes -- is not streamable.
#[test]
fn an_unclosed_whole_segment_is_named_streamable_with_its_own_part_names() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let request = HlsRequest::Resource {
        name: "seg-1-7-2.m4s".to_string(),
    };
    assert!(
        matches!(
            resolve_now(&origin, request.clone()),
            EgressResponse::NotFound
        ),
        "segment 2 has not closed"
    );
    let streamable = origin
        .stream_in_progress_segment(&request)
        .expect("an unclosed seg- resource is streamable");
    assert_eq!(streamable.name, "seg-1-7-2.m4s");
    assert_eq!(streamable.track, DEFAULT_TRACK_ID);
    assert_eq!(streamable.number, broadcast_hls::MediaSequence::new(2));
    let part = streamable.part_name(PartIndex::new(1), "m4s");
    assert_eq!(part, "part-1-7-2.1.m4s");
    assert!(
        matches!(
            ResourceFile::parse(&part, Container::Fmp4),
            Some(ResourceFile::Part(PartFile { index, number, .. }))
                if index == PartIndex::new(1) && number == 2
        ),
        "the part name is the one `HlsOrigin::resolve` itself parses"
    );

    for other in [
        "iframe-seg-1-7-2.m4s",
        "seg-1-8-2.m4s",
        "part-1-7-2.0.m4s",
        "init-1-7-1.mp4",
        "media.m3u8",
    ] {
        assert_eq!(
            origin.stream_in_progress_segment(&HlsRequest::Resource {
                name: other.to_string()
            }),
            None,
            "{other}"
        );
    }
}

/// R11-h (#4711): the number in a `seg-` name is the PUBLIC Media Sequence
/// Number, so the in-progress segment carries it unchanged whatever the
/// origin's offset, and its part names resolve against the Trunk's own
/// sequence after a reconnect or a recorder restart.
#[test]
fn an_in_progress_segment_keeps_the_public_number_at_every_offset() {
    for offset in [0u64, 1, 2, 3, 300, 1 << 33] {
        let (_trunk, origin, writer) = make_origin_at(offset);
        seg(&writer, 1, Duration::from_secs_f64(4.0), false);
        part(&writer, 2, 0, true);
        let public = origin.next_media_sequence();
        assert_eq!(public.value(), offset + 2, "offset {offset}");
        let name = origin.segment_name(DEFAULT_TRACK_ID, SegmentSeq::new(2), "m4s");
        let request = HlsRequest::Resource { name: name.clone() };
        assert!(
            matches!(
                resolve_now(&origin, request.clone()),
                EgressResponse::NotFound
            ),
            "offset {offset}: segment 2 has not closed"
        );
        let streamable = origin
            .stream_in_progress_segment(&request)
            .expect("an unclosed seg- resource is streamable");
        assert_eq!(streamable.number, public, "offset {offset}");
        assert_eq!(
            origin.internal_sequence(streamable.number),
            Some(SegmentSeq::new(2)),
            "offset {offset}"
        );
        let first_part = streamable.part_name(PartIndex::new(0), "m4s");
        assert!(
            matches!(
                resolve_now(&origin, HlsRequest::Resource { name: first_part }),
                EgressResponse::Ready { .. }
            ),
            "offset {offset}: the part named from the segment resolves"
        );
    }
}

// Audit 20 finding 52 (#2863): `FUTURE_PART_SEGMENT_BOUND` is the deepest
// segment a part fetch may name; one past it is `NotFound` promptly
// rather than parked.
#[test]
fn part_request_beyond_the_future_segment_bound_is_not_found() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let at_bound = resolve_with_deadline(
        &origin,
        HlsRequest::Resource {
            name: origin.part_name(
                DEFAULT_TRACK_ID,
                SegmentSeq::new(1 + FUTURE_PART_SEGMENT_BOUND),
                PartIndex::new(0),
                "m4s",
            ),
        },
        0,
        1_000_000_000,
    );
    assert!(
        matches!(at_bound, EgressResponse::Await { .. }),
        "a part at the bound is held open, got {at_bound:?}"
    );

    let beyond = resolve_with_deadline(
        &origin,
        HlsRequest::Resource {
            name: origin.part_name(
                DEFAULT_TRACK_ID,
                SegmentSeq::new(2 + FUTURE_PART_SEGMENT_BOUND),
                PartIndex::new(0),
                "m4s",
            ),
        },
        0,
        1_000_000_000,
    );
    assert!(
        matches!(beyond, EgressResponse::NotFound),
        "a part past the bound must be NotFound, got {beyond:?}"
    );
}

// Audit 20 finding 52 (#2863): the I-frame playlist enforces the same
// `ABUSE_MSN_FUTURE_BOUND` as the Media Playlist.
#[test]
fn iframe_far_future_msn_rejected() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let outcome = resolve_now(
        &origin,
        iframe_playlist_request(BlockingQuery {
            hls_msn: Some(1002),
            ..Default::default()
        }),
    );
    assert!(
        matches!(outcome, EgressResponse::BadRequest { .. }),
        "got {outcome:?}"
    );
}

/// RFC 8216bis §6.2.5.2: the I-frame playlist has no Partial Segments, so its last segment is
/// the last closed one and `_HLS_msn` may be at most that plus two: with segment 1 closed,
/// 3 is held and 4 is a Bad Request.
#[test]
fn iframe_msn_bound_is_the_last_closed_segment_plus_two() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let at_bound = resolve_now(
        &origin,
        iframe_playlist_request(BlockingQuery {
            hls_msn: Some(3),
            ..Default::default()
        }),
    );
    assert!(
        !matches!(at_bound, EgressResponse::BadRequest { .. }),
        "last_closed + 2 must be accepted: {at_bound:?}"
    );
    let past_bound = resolve_now(
        &origin,
        iframe_playlist_request(BlockingQuery {
            hls_msn: Some(4),
            ..Default::default()
        }),
    );
    assert!(
        matches!(past_bound, EgressResponse::BadRequest { .. }),
        "last_closed + 3 must be rejected: {past_bound:?}"
    );
}

// --- cold Media Playlist hold ---------------------------------------

fn make_cold_origin(hold: bool) -> (Arc<Trunk>, HlsOrigin, media_plane::trunk::SegmentWriter) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("first segment writer");
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500))
        .with_hold_cold_playlist(hold),
    )
    .expect("valid configuration");
    origin.set_init(vec![0xAAu8; 8]);
    (trunk, origin, writer)
}

fn playlist_request(query: BlockingQuery) -> HlsRequest {
    HlsRequest::Playlist {
        track_id: DEFAULT_TRACK_ID,
        query,
    }
}

fn iframe_playlist_request(query: BlockingQuery) -> HlsRequest {
    HlsRequest::IFramePlaylist {
        track_id: DEFAULT_TRACK_ID,
        query,
        media_playlist_name: "media.m3u8".to_string(),
    }
}

fn resolve_with_deadline(
    origin: &HlsOrigin,
    request: HlsRequest,
    now_ns: u64,
    deadline_ns: u64,
) -> EgressResponse<HlsBody> {
    origin.resolve(
        request,
        stage::Instant::from_nanos(now_ns),
        AwaitPolicy::new(stage::Instant::from_nanos(deadline_ns)),
    )
}

const COLD_HOLD_DEADLINE_NS: u64 = 5_000_000_000;

#[test]
fn hold_cold_playlist_defaults_on() {
    const { assert!(HOLD_COLD_PLAYLIST_DEFAULT) };
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            core::time::Duration::from_secs(4),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000),
    )
    .expect("valid configuration");
    assert!(origin.hold_cold_playlist);
}

#[test]
fn cold_playlist_request_without_msn_awaits() {
    let (_trunk, origin, writer) = make_cold_origin(true);
    part(&writer, 1, 0, true);
    let response = resolve_with_deadline(
        &origin,
        playlist_request(BlockingQuery::default()),
        0,
        COLD_HOLD_DEADLINE_NS,
    );
    assert!(
        matches!(response, EgressResponse::Await { .. }),
        "got {response:?}"
    );
}

#[test]
fn cold_playlist_request_is_answered_once_a_segment_closes() {
    let (_trunk, origin, writer) = make_cold_origin(true);
    part(&writer, 1, 0, true);
    part(&writer, 1, 1, false);
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let response = resolve_with_deadline(
        &origin,
        playlist_request(BlockingQuery::default()),
        0,
        COLD_HOLD_DEADLINE_NS,
    );
    let EgressResponse::Ready {
        body: HlsBody::Playlist(body),
        ..
    } = response
    else {
        panic!("expected Ready(Playlist), got {response:?}");
    };
    assert!(body.contains("#EXTINF:"), "body: {body}");
}

#[test]
fn cold_iframe_playlist_request_without_msn_awaits() {
    let (_trunk, origin, writer) = make_cold_origin(true);
    part(&writer, 1, 0, true);
    let response = resolve_with_deadline(
        &origin,
        iframe_playlist_request(BlockingQuery::default()),
        0,
        COLD_HOLD_DEADLINE_NS,
    );
    assert!(
        matches!(response, EgressResponse::Await { .. }),
        "got {response:?}"
    );
}

#[test]
fn iframe_cold_hold_wins_over_part_without_msn() {
    let (_trunk, origin, writer) = make_cold_origin(true);
    part(&writer, 1, 0, true);
    let response = origin.resolve(
        iframe_playlist_request(BlockingQuery {
            hls_part: Some(0),
            ..BlockingQuery::default()
        }),
        stage::Instant::ZERO,
        AwaitPolicy::new(stage::Instant::from_nanos(COLD_HOLD_DEADLINE_NS)),
    );
    assert!(
        matches!(response, EgressResponse::Await { .. }),
        "today's iframe resolver checks the cold hold first"
    );
}

#[test]
fn cold_iframe_playlist_request_is_answered_once_a_segment_closes() {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("first segment writer");
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::from_millis(500))
        .with_hold_cold_playlist(true),
    )
    .expect("valid configuration");
    let init = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
    origin.set_init(Bytes::from(init));
    let bytes = test_fixtures::read("hls/cmaf-fmp4/index0.m4s");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(bytes),
            SegmentSeq::new(1),
            Duration::from_secs(1),
            stage::Instant::from_nanos(0),
            false,
        ))
        .expect("publish");
    let response = resolve_with_deadline(
        &origin,
        iframe_playlist_request(BlockingQuery::default()),
        0,
        COLD_HOLD_DEADLINE_NS,
    );
    let EgressResponse::Ready {
        body: HlsBody::Playlist(body),
        ..
    } = response
    else {
        panic!("expected Ready(Playlist), got {response:?}");
    };
    assert!(body.contains("#EXT-X-I-FRAMES-ONLY"), "body: {body}");
}

#[test]
fn cold_playlist_hold_gives_up_at_the_deadline() {
    let (_trunk, origin, _writer) = make_cold_origin(true);
    let response = resolve_with_deadline(
        &origin,
        playlist_request(BlockingQuery::default()),
        COLD_HOLD_DEADLINE_NS,
        COLD_HOLD_DEADLINE_NS,
    );
    assert!(
        matches!(response, EgressResponse::NotFound),
        "got {response:?}"
    );
}

#[test]
fn cold_hold_off_answers_at_once() {
    let (_trunk, origin, writer) = make_cold_origin(false);
    part(&writer, 1, 0, true);
    let response = resolve_with_deadline(
        &origin,
        playlist_request(BlockingQuery::default()),
        0,
        COLD_HOLD_DEADLINE_NS,
    );
    let EgressResponse::Ready {
        body: HlsBody::Playlist(body),
        ..
    } = response
    else {
        panic!("expected Ready(Playlist), got {response:?}");
    };
    assert!(!body.contains("#EXTINF:"), "body: {body}");
}

#[test]
fn msn_requests_on_a_cold_stream_keep_their_semantics() {
    let (_trunk, origin, writer) = make_cold_origin(true);
    part(&writer, 1, 0, true);
    let query = BlockingQuery {
        hls_msn: Some(1),
        hls_part: Some(0),
        ..Default::default()
    };
    let satisfied =
        resolve_with_deadline(&origin, playlist_request(query), 0, COLD_HOLD_DEADLINE_NS);
    assert!(
        matches!(
            satisfied,
            EgressResponse::Ready {
                body: HlsBody::Playlist(_),
                ..
            }
        ),
        "a requested part that exists is served at once: {satisfied:?}"
    );

    let waiting = resolve_with_deadline(
        &origin,
        playlist_request(BlockingQuery {
            hls_msn: Some(1),
            ..Default::default()
        }),
        0,
        COLD_HOLD_DEADLINE_NS,
    );
    assert!(
        matches!(waiting, EgressResponse::Await { .. }),
        "got {waiting:?}"
    );

    let bad = resolve_with_deadline(
        &origin,
        playlist_request(BlockingQuery {
            hls_part: Some(0),
            ..Default::default()
        }),
        0,
        COLD_HOLD_DEADLINE_NS,
    );
    assert!(
        matches!(bad, EgressResponse::BadRequest { .. }),
        "got {bad:?}"
    );
}

// --- EXT-X-DATERANGE rendering from the trunk event ring (#965) -----

/// MUTATION VERIFIED: dropping the `events_in_segment` loop (or the
/// `time_anchor()` gate) from `render_playlist` makes all three
/// assertions below fail — the playlist no longer carries the
/// `#EXT-X-DATERANGE` line, its `SCTE35-OUT=` attribute, or its
/// `ID="2002"`. `if let Ok(dr)` (rather than `unwrap`) is the deliberate
/// skip, not asserted here, because `time_anchor` is set in this test so
/// no event legitimately fails conversion.
#[test]
fn trunk_events_render_as_ext_x_daterange() {
    // splice_insert, event_id=2002, pts=2_160_000 (~24s at 90kHz) — the
    // same fixture timed-metadata's own timeline tests use.
    let splice_bytes = test_fixtures::read("scte35/splice-insert-2002.bin");

    let (trunk, origin, writer) = make_origin();

    // Give the event log a wall-clock anchor so drafts can carry a
    // START-DATE, and a media-clock one so the event resolves immediately.
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });

    // Parse the splice into a TimedEvent and publish it to the event ring,
    // Media-anchored at its own PTS (2_160_000, unwrapped on first call).
    let mut timeline = timed_metadata::Timeline::default();
    let ev = timeline.push_scte35(&splice_bytes).unwrap();
    let trunk_writer = trunk.writer().expect("first trunk writer");
    trunk_writer.publish_event(
        ev.clone(),
        EventAnchor::Media(ev.at.unwrap_or(MediaTime::from_90khz_ticks(0))),
    );

    // Segment 1 spans [0, 4_000_000) — includes the cue's PTS.
    writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
    writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(4_000_000));
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);

    let playlist = origin
        .render_playlist(DEFAULT_TRACK_ID, None)
        .expect("render");
    assert!(
        playlist.contains("#EXT-X-DATERANGE"),
        "playlist should contain EXT-X-DATERANGE, got: {playlist}"
    );
    assert!(
        playlist.contains("SCTE35-OUT="),
        "daterange should carry SCTE35-OUT attribute: {playlist}"
    );
    assert!(
        playlist.contains("ID=\"2002\""),
        "daterange ID should be the event_id: {playlist}"
    );
}

/// MUTATION VERIFIED: replacing the `if let Ok(dr)` guard in
/// `render_playlist` with a bare `timeline.to_daterange(&entry.event)`
/// (i.e. unwrapping the `Err`) makes this test fail — an Emsg-sourced
/// event that `to_daterange` rejects ("event is not SCTE-35-sourced")
/// would panic `render_playlist` instead of being skipped. This test
/// pins that skip: with a time anchor set and the event inside the
/// segment span, no `#EXT-X-DATERANGE` line may appear (and rendering
/// must not panic).
#[test]
fn non_scte35_events_are_silently_skipped() {
    use timed_metadata::event::{EventKind, SourcePayload};
    use timed_metadata::{MediaDuration, TimedEvent};

    let (trunk, origin, writer) = make_origin();
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });

    // An Emsg-sourced event, Media-anchored inside segment 1's span — the
    // kinds of event that legitimately cannot become a DATERANGE.
    let emsg_ev = TimedEvent::new(
        EventKind::Unspecified,
        SourcePayload::Emsg {
            scheme_id_uri: "urn:example".to_string(),
            value: "1".to_string(),
            raw: vec![0x01, 0x02],
        },
    )
    .with_id(7)
    .with_at(MediaTime::from_90khz_ticks(2_000_000))
    .with_duration(MediaDuration::from_90khz_ticks(2_000_000));
    let trunk_writer = trunk.writer().expect("first trunk writer");
    trunk_writer.publish_event(
        emsg_ev,
        EventAnchor::Media(MediaTime::from_90khz_ticks(2_000_000)),
    );

    writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
    writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(4_000_000));
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);

    let playlist = origin
        .render_playlist(DEFAULT_TRACK_ID, None)
        .expect("render");
    assert!(
        !playlist.contains("#EXT-X-DATERANGE"),
        "no DATERANGE expected for a non-SCTE-35 event: {playlist}"
    );
}

// --- master playlist (unaffected by the Trunk migration) -------------

#[test]
fn master_playlist_has_stream_inf() {
    let m = master_playlist_m3u8("media.m3u8", 5_000_000).expect("renders");
    assert!(m.contains("#EXTM3U"));
    assert!(m.contains("#EXT-X-STREAM-INF"));
    assert!(m.contains("media.m3u8"));
}

#[test]
fn master_playlist_points_at_configured_playlist_name() {
    let m = master_playlist_m3u8("index.m3u8", 5_000_000).expect("renders");
    assert!(m.contains("index.m3u8"));
    assert!(!m.contains("media.m3u8"));
}

// Audit 20 finding 31 (#2842): the media-playlist name is a caller
// string rendered as a URI line, so an embedded newline must be refused
// rather than injecting #EXT-X lines into the master playlist.
#[test]
fn master_playlist_rejects_an_injecting_playlist_name() {
    for bad in [
        "media.m3u8\n#EXT-X-ENDLIST",
        "media.m3u8\r#EXT-X-ENDLIST",
        "media\"quoted.m3u8",
    ] {
        assert!(
            matches!(
                master_playlist_m3u8(bad, 5_000_000),
                Err(broadcast_hls::Error::InvalidUri { .. })
            ),
            "{bad:?} must be refused"
        );
    }
}

// --- 1. playlist rendered from a populated Trunk matches the expected
//        shape ---------------------------------------------------------

/// MUTATION VERIFIED: changing `render_playlist`'s
/// `low_latency: Some(...)` to `None` makes this test's
/// `assert!(m.contains("#EXT-X-PART-INF"))` (and every other
/// LL-HLS-tag assertion) fail — `to_m3u8()` omits the entire
/// low-latency header block when `low_latency` is `None`, so none of
/// `#EXT-X-PART-INF`/`#EXT-X-SERVER-CONTROL`/`#EXT-X-PART` appear in the
/// rendered body. Recompiled and re-run to confirm the failure, then
/// reverted.
#[test]
fn playlist_rendered_from_populated_trunk_matches_expected_shape() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    part(&writer, 2, 0, true);
    part(&writer, 2, 1, false);

    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            cache,
        } => {
            assert_eq!(cache, CachePolicy::NoCache);
            m
        }
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };

    // RFC 8216bis §8 (issue #871): this playlist's true minimum is 6
    // (EXT-X-MAP without EXT-X-I-FRAMES-ONLY) — none of the LL-HLS
    // directives it also carries require any version at all. The old
    // hardcoded `EXT-X-VERSION:9` over-declared and would have locked
    // out every client on protocol version 6, 7, or 8.
    assert!(body.contains("#EXT-X-VERSION:6"), "body: {body}");
    assert!(!body.contains("#EXT-X-VERSION:9"), "body: {body}");
    assert!(body.contains("#EXT-X-TARGETDURATION:4"), "body: {body}");
    assert!(
        body.contains("#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5"),
        "body: {body}"
    );
    assert!(
        body.contains("#EXT-X-PART-INF:PART-TARGET=0.5"),
        "body: {body}"
    );
    assert!(
        body.contains("#EXT-X-MAP:URI=\"init-1-7-1.mp4\""),
        "body: {body}"
    );
    assert!(body.contains("seg-1-7-1.m4s"), "body: {body}");
    assert!(
        body.contains("#EXT-X-PART:DURATION=0.5") && body.contains("INDEPENDENT=YES"),
        "body: {body}"
    );
    assert!(body.contains("#EXT-X-PRELOAD-HINT"), "body: {body}");
    assert!(
        body.contains("part-1-7-2.2.m4s"),
        "preload hint for the next part: {body}"
    );
}

/// Issue #1577. RFC 8216bis Appendix B.1: a Playlist with an EXT-X-PART
/// tag and no EXT-X-ENDLIST names the next Partial Segment in an
/// EXT-X-PRELOAD-HINT. Right after segment 1 closes, with no part of
/// segment 2 yet, the hint is part 0 of segment 2, and the server holds a
/// request for that resource open (section 6.2.6) rather than 404ing it.
#[test]
fn preload_hint_present_between_segments() {
    let (_trunk, origin, writer) = make_origin();
    part(&writer, 1, 0, true);
    part(&writer, 1, 1, false);
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);

    let body = render_body(&origin);
    assert!(body.contains("#EXT-X-PART:"), "body: {body}");
    assert!(
        body.contains("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-7-2.0.m4s\""),
        "hint names part 0 of the next segment: {body}"
    );

    let first = origin.resolve(
        HlsRequest::Resource {
            name: "part-1-7-2.0.m4s".to_string(),
        },
        stage::Instant::from_nanos(0),
        AwaitPolicy::new(stage::Instant::from_nanos(5_000_000_000)),
    );
    assert!(
        matches!(first, EgressResponse::Await { .. }),
        "the hinted resource blocks, got {first:?}"
    );
    part(&writer, 2, 0, true);
    let served = resolve_now(
        &origin,
        HlsRequest::Resource {
            name: "part-1-7-2.0.m4s".to_string(),
        },
    );
    assert!(
        matches!(served, EgressResponse::Ready { .. }),
        "served once produced, got {served:?}"
    );
}

// --- 2. a preload-hinted part BLOCKS until produced, then serves -----

/// MUTATION VERIFIED: changing `resolve_resource`'s `never_will` check
/// (whether the requested part's segment has already closed, via
/// `last_closed_segment`) to always `true` ("never will produce this
/// part") makes this test's first assertion fail: the not-yet-produced
/// part resolves `NotFound` immediately instead of `Await`, so
/// `assert!(matches!(first, EgressResponse::Await { .. }))` sees
/// `NotFound` and fails. Recompiled and re-run to confirm the failure,
/// then reverted. This is the RFC 8216bis section 6.2.2 behaviour that
/// shipped as multimux 0.2.1's bug fix — regressing it would break the
/// live camera route.
#[test]
fn preload_hinted_part_blocks_until_produced_then_serves() {
    let (trunk, origin, writer) = make_origin();
    let origin = Arc::new(origin);

    // Not produced yet: must Await, not NotFound.
    let deadline = stage::Instant::from_nanos(5_000_000_000);
    let policy = AwaitPolicy::new(deadline);
    let first = origin.resolve(
        HlsRequest::Resource {
            name: "part-1-7-1.0.m4s".to_string(),
        },
        stage::Instant::from_nanos(0),
        policy,
    );
    assert!(
        matches!(first, EgressResponse::Await { .. }),
        "expected Await before the part exists, got {first:?}"
    );

    // Register a real Trunk::listen() wake-up and block a worker thread
    // on it -- the actual mechanism a real adapter (Step 5) uses, not a
    // poll loop -- to prove the part genuinely blocks rather than
    // merely returning Await once and never resolving.
    let listener = trunk.listen().expect("listener slot available");
    let woken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let woken2 = std::sync::Arc::clone(&woken);
    // HANG GUARD (issue #807): deliberately generous, same reasoning as
    // `media-plane/src/trunk/mod.rs`'s own `Trunk::listen()` wake tests --
    // the claim is "wakes rather than parking forever", not "wakes
    // within N seconds"; the publish happens on another thread, so a
    // tight bound would measure the machine's scheduler, not this code.
    let waiter = std::thread::spawn(move || {
        let ok = listener.wait_deadline(Instant::now() + Duration::from_secs(60));
        woken2.store(ok, std::sync::atomic::Ordering::SeqCst);
    });

    // Produce the part the request was waiting on.
    part(&writer, 1, 0, true);

    waiter.join().expect("waiter thread must not panic");
    assert!(
        woken.load(std::sync::atomic::Ordering::SeqCst),
        "Trunk::listen() must wake once publish_part lands"
    );

    // Re-resolving now must serve it -- not 404.
    match origin.resolve(
        HlsRequest::Resource {
            name: "part-1-7-1.0.m4s".to_string(),
        },
        stage::Instant::from_nanos(1),
        policy,
    ) {
        EgressResponse::Ready {
            body: HlsBody::Resource(bytes),
            cache,
        } => {
            assert_eq!(bytes, Bytes::from(vec![0u8; 4]));
            assert_eq!(cache, CachePolicy::Immutable);
        }
        other => panic!("expected Ready once produced, got {other:?}"),
    }
}

/// MUTATION VERIFIED: removing `EgressResponse::pending`'s expiry check
/// (i.e. always returning `Await`) would make a client wait forever for
/// a part that will never exist -- this test proves the OTHER half of
/// the bound: once `now` reaches the caller's own `AwaitPolicy::deadline`,
/// resolve must stop Awaiting. Changing the deadline comparison in
/// `resolve_resource`'s `EgressResponse::pending(await_policy, now, now)`
/// call to ignore `now` (always pass `stage::Instant::from_nanos(0)`) makes
/// this test's final assertion fail: `resolve` at `now == deadline`
/// keeps returning `Await` instead of `NotFound`. Recompiled and re-run
/// to confirm the failure, then reverted.
#[test]
fn awaiting_part_is_bounded_by_await_policy_deadline() {
    let (_trunk, origin, _writer) = make_origin();
    let deadline = stage::Instant::from_millis(1_000);
    let policy = AwaitPolicy::new(deadline);

    let still_waiting = origin.resolve(
        HlsRequest::Resource {
            name: "part-1-7-1.0.m4s".to_string(),
        },
        stage::Instant::from_millis(999),
        policy,
    );
    assert!(matches!(still_waiting, EgressResponse::Await { .. }));

    let expired = origin.resolve(
        HlsRequest::Resource {
            name: "part-1-7-1.0.m4s".to_string(),
        },
        deadline,
        policy,
    );
    assert!(
        matches!(expired, EgressResponse::NotFound),
        "expected NotFound once the deadline passed, got {expired:?}"
    );
}

// --- 3. a just-closed segment's final part still serves ---------------

/// MUTATION VERIFIED: this behaviour depends entirely on
/// `media_plane::trunk::SegmentWriter::publish_segment` (`media-plane/src/trunk/mod.rs`) never
/// touching the live-part log. Simulating the old `MediaStore` bug here
/// by having `resolve_resource` check `last_closed_segment() >= seq`
/// ("this segment already closed -> NotFound") **before** checking
/// `Trunk::part_bytes` (i.e. swapping the two checks' order) makes this
/// test's first assertion fail: the just-closed segment's final part
/// resolves `NotFound` instead of `Ready` (`panicked at ...: the
/// just-closed segment's final part must still serve, got NotFound`),
/// because the eager closed-check now shadows the still-valid
/// `part_bytes` hit. Recompiled and re-run to confirm the failure, then
/// reverted. This is the RFC 8216bis boundary behaviour that shipped as
/// multimux 0.2.2's bug fix — regressing it would break the live camera
/// route (its own `#EXT-X-PRELOAD-HINT` part races exactly this
/// boundary every segment).
#[test]
fn just_closed_segment_final_part_still_serves() {
    let (_trunk, origin, writer) = make_origin();
    part(&writer, 1, 0, true);
    part(&writer, 1, 1, false); // segment 1's final part
    seg(&writer, 1, Duration::from_secs_f64(4.0), false); // close segment 1

    match resolve_now(
        &origin,
        HlsRequest::Resource {
            name: "part-1-7-1.1.m4s".to_string(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Resource(bytes),
            ..
        } => assert_eq!(bytes, Bytes::from(vec![1u8; 4])),
        other => panic!("the just-closed segment's final part must still serve, got {other:?}"),
    }

    // A genuinely-nonexistent part of the closed segment is NotFound.
    assert_eq!(
        resolve_now(
            &origin,
            HlsRequest::Resource {
                name: "part-1-7-1.9.m4s".to_string(),
            }
        ),
        EgressResponse::NotFound
    );

    // The playlist must not resurrect the closed segment's parts as
    // "open" -- it is rendered whole.
    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    assert!(
        body.contains("seg-1-7-1.m4s"),
        "closed segment rendered whole: {body}"
    );
    // RFC 8216bis §6.2.2: the closed segment keeps its EXT-X-PART tags
    // (inside the segment, before its EXTINF) for three Target
    // Durations. They are not an *open* segment, and every part line
    // precedes the segment's own EXTINF/URI. The playlist carries parts,
    // so Appendix B.1 requires a preload hint: part 0 of the next
    // segment (#1577).
    assert_eq!(
        body.lines().skip(5).collect::<Vec<_>>(),
        vec![
            "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5,HOLD-BACK=12,CAN-SKIP-UNTIL=24,CAN-SKIP-DATERANGES=YES",
            "#EXT-X-PART-INF:PART-TARGET=0.5",
            "#EXT-X-MAP:URI=\"init-1-7-1.mp4\"",
            "#EXT-X-PART:DURATION=0.5,URI=\"part-1-7-1.0.m4s\",INDEPENDENT=YES",
            "#EXT-X-PART:DURATION=0.5,URI=\"part-1-7-1.1.m4s\"",
            "#EXTINF:4,",
            "seg-1-7-1.m4s",
            "#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-7-2.0.m4s\"",
        ],
        "{body}"
    );
}

/// A segment that a break closes says so when it is published
/// (`SegmentEntry::break_after`): the playlist that first lists it closed has
/// `#EXT-X-DISCONTINUITY` before the hint of the next segment's first part,
/// and the tag stays where it is when that part comes. A client that has
/// seen the next segment's number without the tag does not take it later
/// (#5267).
#[test]
fn a_break_after_a_segment_is_stated_with_the_segment() {
    let (_trunk, origin, writer) = make_origin();
    let playlist = || match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    let after_the_segment = |body: &str| -> Vec<String> {
        let lines = body.lines().skip_while(|line| *line != "seg-1-7-1.m4s");
        lines.skip(1).map(str::to_owned).collect()
    };
    part(&writer, 1, 0, true);
    let closed = SegmentEntry::new(
        Bytes::from(vec![1; 8]),
        SegmentSeq::new(1),
        Duration::from_secs(1),
        stage::Instant::from_nanos(0),
        false,
    );
    writer
        .publish_segment(closed.with_break_after(Some(Duration::from_secs(5))))
        .unwrap();
    assert_eq!(
        after_the_segment(&playlist()),
        [
            "#EXT-X-DISCONTINUITY",
            "#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-7-2.0.m4s\"",
        ]
    );

    let first = PartEntry::new(
        Bytes::from(vec![0; 4]),
        SegmentSeq::new(2),
        PartIndex::new(0),
        Duration::from_millis(500),
        true,
    );
    writer.publish_part(first.with_discontinuous(true));
    assert_eq!(
        after_the_segment(&playlist()),
        [
            "#EXT-X-DISCONTINUITY",
            "#EXT-X-PART:DURATION=0.5,URI=\"part-1-7-2.0.m4s\",INDEPENDENT=YES",
            "#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-7-2.1.m4s\"",
        ]
    );
}

/// A part without bytes is time without media: the playlist lists it with
/// `GAP=YES` (RFC 8216bis §4.4.4.9), in a closed segment and in the open
/// one, and a request for it is not found (#5310).
#[test]
fn a_part_without_bytes_is_listed_as_a_gap_and_not_served() {
    let (_trunk, origin, writer) = make_origin();
    let without_media = |seg_no: u32, idx: u32| {
        writer.publish_part(PartEntry::new(
            Bytes::new(),
            SegmentSeq::new(seg_no),
            PartIndex::new(idx),
            Duration::from_millis(500),
            false,
        ));
    };
    part(&writer, 1, 0, true);
    without_media(1, 1);
    seg(&writer, 1, Duration::from_secs(1), false);
    without_media(2, 0);
    part(&writer, 2, 1, true);

    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    let parts: Vec<&str> = body
        .lines()
        .filter(|line| line.starts_with("#EXT-X-PART:"))
        .collect();
    assert_eq!(
        parts,
        vec![
            "#EXT-X-PART:DURATION=0.5,URI=\"part-1-7-1.0.m4s\",INDEPENDENT=YES",
            "#EXT-X-PART:DURATION=0.5,URI=\"part-1-7-1.1.m4s\",GAP=YES",
            "#EXT-X-PART:DURATION=0.5,URI=\"part-1-7-2.0.m4s\",GAP=YES",
            "#EXT-X-PART:DURATION=0.5,URI=\"part-1-7-2.1.m4s\",INDEPENDENT=YES",
        ],
        "{body}"
    );
    for name in ["part-1-7-1.1.m4s", "part-1-7-2.0.m4s"] {
        let request = HlsRequest::Resource {
            name: name.to_string(),
        };
        assert_eq!(resolve_now(&origin, request), EgressResponse::NotFound);
    }
}

// --- 4. MEDIA-SEQUENCE / DISCONTINUITY-SEQUENCE advance as the window
//        rolls -----------------------------------------------------

/// MUTATION VERIFIED: changing `Window::push`'s eviction guard from
/// `if evicted.discontinuous` to `if false` (never counting an evicted
/// discontinuity) makes this test's
/// `assert!(body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1"))` fail --
/// the tag is omitted entirely (the renderer only emits it when
/// `discontinuity_sequence > 0`), because the counter never advances
/// past `0`. Recompiled and re-run to confirm the failure, then
/// reverted.
#[test]
fn media_sequence_and_discontinuity_sequence_advance_as_window_rolls() {
    let (_trunk, origin, writer) = make_origin(); // window_segments = 4

    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    seg(&writer, 2, Duration::from_secs_f64(4.0), true); // discontinuous
    seg(&writer, 3, Duration::from_secs_f64(4.0), false);
    seg(&writer, 4, Duration::from_secs_f64(4.0), false);

    // Window (capacity 4) holds exactly 1..=4 -- MEDIA-SEQUENCE=1, and
    // segment 2's own #EXT-X-DISCONTINUITY renders in-window (no
    // DISCONTINUITY-SEQUENCE yet, nothing has rolled off).
    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    assert!(body.contains("#EXT-X-MEDIA-SEQUENCE:1"), "body: {body}");
    assert!(
        body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:0"),
        "fresh live playlist always carries DISCONTINUITY-SEQUENCE:0 (Apple 8.17): {body}"
    );
    assert!(body.contains("#EXT-X-DISCONTINUITY\n"), "body: {body}");

    // Roll the window: segment 5 evicts segment 1 (not discontinuous;
    // DISCONTINUITY-SEQUENCE stays 0), segment 6 evicts segment 2
    // (discontinuous -- DISCONTINUITY-SEQUENCE becomes 1).
    seg(&writer, 5, Duration::from_secs_f64(4.0), false);
    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    assert!(body.contains("#EXT-X-MEDIA-SEQUENCE:2"), "body: {body}");
    assert!(
        body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:0"),
        "evicted segment 1 was not discontinuous: {body}"
    );

    seg(&writer, 6, Duration::from_secs_f64(4.0), false);
    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    assert!(body.contains("#EXT-X-MEDIA-SEQUENCE:3"), "body: {body}");
    assert!(
        body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1"),
        "segment 2 (discontinuous) has now rolled off the window: {body}"
    );
}

// --- misc: target-duration MUST, abuse bound, bad request -------------

#[test]
fn published_target_duration_matches_the_rendered_playlist() {
    let (_trunk, origin, writer) = make_origin(); // configured target 4.0
    assert_eq!(origin.published_target_duration(), Duration::from_secs(4));
    seg(&writer, 1, Duration::from_secs_f64(7.5), false);
    let _ = resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    );
    assert_eq!(origin.published_target_duration(), Duration::from_secs(8));
    seg(&writer, 2, Duration::from_secs_f64(20.0), false);
    assert_eq!(origin.published_target_duration(), Duration::from_secs(8));
}

/// The configured target is a `Duration`; `published_target_duration`
/// rounds it up to whole seconds (RFC 8216 §4.3.3.1), so 2.5 s is 3 s, not
/// a truncation to 2 s — the typed value survives the config edge (#2731).
#[test]
fn configured_target_duration_is_a_duration() {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let origin = HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            Duration::from_millis(2500),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000),
    )
    .expect("valid configuration");
    assert_eq!(origin.published_target_duration(), Duration::from_secs(3));
}

#[test]
fn target_duration_is_max_of_configured_and_actual_segment_duration() {
    let (_trunk, origin, writer) = make_origin(); // configured target 4.0
    seg(&writer, 1, Duration::from_secs_f64(7.5), false);
    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    assert!(
        body.contains("#EXT-X-TARGETDURATION:8"),
        "TARGETDURATION must be round(7.5)=8, not the configured target: {body}"
    );
}

#[test]
fn far_future_msn_rejected() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let outcome = resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_msn: Some(1002),
                hls_part: None,
                hls_skip: None,
                hls_primary: None,
            },
        },
    );
    assert!(matches!(outcome, EgressResponse::BadRequest { .. }));
}

/// RFC 8216bis §6.2.5.2: `_HLS_msn` at `last_closed + 2` is the
/// spec's bound — it MUST be accepted. With one segment closed (seq=1),
/// the last closed is 1, so `_HLS_msn=3` (last_closed + 2) is accepted
/// and the request blocks (returns Pending, not BadRequest).
#[test]
fn msn_at_spec_bound_is_accepted() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let outcome = resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_msn: Some(3),
                hls_part: None,
                hls_skip: None,
                hls_primary: None,
            },
        },
    );
    assert!(
        !matches!(outcome, EgressResponse::BadRequest { .. }),
        "msn at spec bound (last_closed+2) must be accepted, not rejected"
    );
}

/// RFC 8216bis §6.2.5.2: `_HLS_msn` one beyond the spec's +2 SHOULD
/// boundary is rejected. With one segment closed (seq=1, last_closed=1),
/// the live edge in_progress_seg is 1 (not 2, because no parts exist to
/// advance it), so `_HLS_msn=4` (1 + 2 + 1) is rejected.
#[test]
fn msn_one_beyond_spec_bound_is_rejected() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    // With segments up to 1 closed, in_progress_seg is 1.
    // _HLS_msn > 1 + 2 == 3 → rejected. So msn=4 is rejected.
    let outcome = resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_msn: Some(4),
                hls_part: None,
                hls_skip: None,
                hls_primary: None,
            },
        },
    );
    assert!(
        matches!(outcome, EgressResponse::BadRequest { .. }),
        "msn at spec bound + 1 (last_closed+3) must be rejected"
    );
}

#[test]
fn part_without_msn_rejected() {
    let (_trunk, origin, _writer) = make_origin();
    let outcome = resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_msn: None,
                hls_part: Some(0),
                hls_skip: None,
                hls_primary: None,
            },
        },
    );
    assert!(matches!(outcome, EgressResponse::BadRequest { .. }));
}

#[test]
fn resolve_resource_init_present() {
    let (_trunk, origin, _writer) = make_origin();
    match resolve_now(
        &origin,
        HlsRequest::Resource {
            name: "init-1.mp4".to_string(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Resource(bytes),
            cache,
        } => {
            assert_eq!(bytes, Bytes::from(vec![0xAAu8; 8]));
            // The bare name means "the current init" and can change.
            assert_eq!(cache, CachePolicy::NoCache);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn resolve_resource_unmatched_filename_not_found() {
    let (_trunk, origin, _writer) = make_origin();
    assert_eq!(
        resolve_now(
            &origin,
            HlsRequest::Resource {
                name: "not-a-thing.txt".to_string(),
            }
        ),
        EgressResponse::NotFound
    );
}

// --- issue #873: Container x low-latency matrix -----------------------
//
// Every cell below asserts on rendered playlist text AND on request
// resolution (fetch every URI the rendered text itself advertised, never
// a hard-coded filename) -- "advertised == servable" is the entire
// reason `HlsOrigin` exists, per the issue. `EXT-X-VERSION` is checked
// against `broadcast_hls::MediaPlaylist::computed_version()` re-derived
// from a round-trip parse of the rendered text -- never an independently
// guessed integer literal, which is exactly the bug issue #871 removed.

fn make_origin_with(
    container: Container,
    low_latency_ms: Option<u32>,
) -> (Arc<Trunk>, HlsOrigin, media_plane::trunk::SegmentWriter) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("first segment writer");
    let mut config = HlsOriginConfig::for_profile(
        broadcast_core::Profile::Headend,
        Arc::clone(&trunk),
        core::time::Duration::from_secs(4),
        nz(4),
        7,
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
            .with_max_top_level_boxes(1 << 16),
    )
    .with_max_cached_renders(16)
    .with_init_history(8)
    .with_max_frame_rate_millihertz(300_000)
    .with_container(container);
    if let Some(ms) = low_latency_ms {
        config = config.with_low_latency(Duration::from_millis(u64::from(ms)));
    }
    let origin = HlsOrigin::new(config).expect("valid configuration");
    (trunk, origin, writer)
}

fn render_body(origin: &HlsOrigin) -> String {
    match resolve_now(
        origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    }
}

/// The `#EXT-X-VERSION:<n>` value present in `body`, if any.
fn extract_version_tag(body: &str) -> Option<u8> {
    body.lines()
        .find_map(|l| l.strip_prefix("#EXT-X-VERSION:")?.parse::<u8>().ok())
}

/// Every segment URI (the line immediately after a `#EXTINF:` line), in
/// playlist order -- exactly what a real client would fetch next.
fn segment_uris(body: &str) -> Vec<String> {
    let lines: Vec<&str> = body.lines().collect();
    let mut out = Vec::new();
    for i in 0..lines.len() {
        if lines[i].starts_with("#EXTINF:")
            && let Some(next) = lines.get(i + 1)
            && !next.starts_with('#')
        {
            out.push((*next).to_string());
        }
    }
    out
}

/// Every `#EXT-X-PART:` line's `URI="..."` value, in order.
fn part_uris(body: &str) -> Vec<String> {
    body.lines()
        .filter(|l| l.starts_with("#EXT-X-PART:"))
        .filter_map(|l| {
            let start = l.find("URI=\"")? + "URI=\"".len();
            let rest = &l[start..];
            let end = rest.find('"')?;
            Some(rest[..end].to_string())
        })
        .collect()
}

/// Assert the rendered `#EXT-X-VERSION` equals `broadcast_hls`'s own
/// `computed_version()`, re-derived by round-trip parsing the rendered
/// text -- never an integer this test independently guessed. Returns the
/// rendered value so a caller can make a further, non-vacuous claim
/// about it.
fn assert_version_matches_broadcast_hls_derivation(body: &str) -> Option<u8> {
    let parsed = MediaPlaylist::parse(body, &test_harness::limits::hls())
        .expect("rendered body must round-trip parse");
    let rendered = extract_version_tag(body);
    assert_eq!(
        rendered,
        parsed.computed_version(),
        "rendered #EXT-X-VERSION must equal broadcast_hls's own derivation, body: {body}"
    );
    rendered
}

/// [`assert_version_matches_broadcast_hls_derivation`] **plus a
/// non-vacuity guard**: the playlist must actually trigger at least one
/// RFC 8216bis §8 version rule, so the equality above cannot pass by
/// comparing `None` against `None`.
///
/// Without this, a cell whose every `#EXTINF` is integral (e.g. a
/// duration of exactly `4.0`, which renders `#EXTINF:4,`) trips no §8
/// row at all, and the derivation could be entirely broken while the
/// test stayed green. Real segmenters cut on keyframes, not whole
/// seconds, so a fractional `#EXTINF` is also the realistic shape --
/// cf. `private/fixtures/hls/spec/9.1-simple-media-playlist.m3u8` (`#EXTINF:9.009`,
/// `#EXT-X-VERSION:3`).
fn assert_version_present_and_matches_derivation(body: &str) -> u8 {
    assert_version_matches_broadcast_hls_derivation(body).unwrap_or_else(|| {
        panic!(
            "this cell must trigger a real RFC 8216bis §8 version rule -- a \
                 missing #EXT-X-VERSION makes the derivation check vacuous, body: {body}"
        )
    })
}

/// MUTATION VERIFIED (issue #873): making `HlsOriginConfig::with_container`
/// a no-op (so every origin renders as `Fmp4` regardless of the
/// `Container` passed to it) makes this test's
/// `assert!(!body.contains("#EXT-X-MAP"))` fail -- the mutated build
/// unconditionally emits `#EXT-X-MAP:URI="init-1.mp4"`, and the `.ts`
/// URI assertions fail too (segments render as `seg-1-7-1.m4s` instead of
/// `seg-1-7-1.ts`). Recompiled and re-run to confirm the failure (see the
/// PR description for the pasted `cargo test` output), then reverted.
/// The mutation bites four tests in total -- this one, the low-latency
/// `MpegTs` cell, the integral-`EXTINF` version case, and the
/// cross-container refusal.
#[test]
fn mpegts_classic_no_map_ts_uris_no_ll_tags() {
    let (_trunk, origin, writer) = make_origin_with(Container::MpegTs, None);
    // Fractional, like every real keyframe-cut segment (and like the
    // RFC's own classic examples) -- so RFC 8216bis §8 row 3
    // (floating-point EXTINF) genuinely fires and the version assertion
    // below is not `None == None`.
    seg(&writer, 1, Duration::from_secs_f64(4.004), false);

    let body = render_body(&origin);
    assert!(!body.contains("#EXT-X-MAP"), "body: {body}");
    assert!(!body.contains("#EXT-X-PART"), "body: {body}");
    assert!(!body.contains("#EXT-X-SERVER-CONTROL"), "body: {body}");
    assert!(!body.contains("#EXT-X-PRELOAD-HINT"), "body: {body}");
    assert!(!body.contains(".m4s"), "body: {body}");
    assert!(body.contains("seg-1-7-1.ts"), "body: {body}");
    assert_version_present_and_matches_derivation(&body);

    // advertised == servable: fetch every URI the rendered text itself
    // named, and check its bytes against what was actually published
    // (via this crate's own `ResourceFile`, not a hard-coded filename).
    let uris = segment_uris(&body);
    assert_eq!(uris, vec!["seg-1-7-1.ts".to_string()]);
    for uri in uris {
        let Some(ResourceFile::Segment(SegmentFile {
            number: seq,
            instance: Some(7),
            ..
        })) = ResourceFile::parse(&uri, Container::MpegTs)
        else {
            panic!("expected segment {uri} named by instance 7");
        };
        match resolve_now(&origin, HlsRequest::Resource { name: uri.clone() }) {
            EgressResponse::Ready {
                body: HlsBody::Resource(bytes),
                ..
            } => assert_eq!(bytes, Bytes::from(vec![seq as u8; 8])),
            other => panic!("expected Ready for {uri}, got {other:?}"),
        }
    }
}

/// MUTATION VERIFIED (issue #873): making `HlsOriginConfig::with_container`
/// a no-op makes this test's `assert!(!body.contains("#EXT-X-MAP"))`
/// fail identically to the classic-`MpegTs` test above, and the part
/// URIs render as `part-1-7-2.0.m4s` instead of `part-1-7-2.0.ts`, so
/// `assert!(body.contains("part-1-7-2.0.ts"))` also fails. Recompiled and
/// re-run to confirm, then reverted.
#[test]
fn mpegts_low_latency_part_ts_uris_blocking_part_requests_resolve() {
    let (trunk, origin, writer) = make_origin_with(Container::MpegTs, Some(500));
    let origin = Arc::new(origin);
    // A closed segment with a fractional (keyframe-cut) duration, so
    // RFC 8216bis §8 row 3 fires and the version assertion below is not
    // `None == None`; segment 2 is then the open one carrying live parts.
    seg(&writer, 1, Duration::from_secs_f64(4.004), false);
    part(&writer, 2, 0, true);
    part(&writer, 2, 1, false);

    let body = render_body(&origin);
    assert!(!body.contains("#EXT-X-MAP"), "body: {body}");
    assert!(body.contains("#EXT-X-PART-INF"), "body: {body}");
    assert!(body.contains("#EXT-X-PART:"), "body: {body}");
    assert!(body.contains("seg-1-7-1.ts"), "body: {body}");
    assert!(body.contains("part-1-7-2.0.ts"), "body: {body}");
    assert!(!body.contains(".m4s"), "body: {body}");
    // LL-HLS directives add no §8 version requirement of their own --
    // the finding that killed the old hardcoded `EXT-X-VERSION:9` --
    // so this must derive to exactly the same value as the classic
    // MpegTs cell above.
    assert_version_present_and_matches_derivation(&body);

    // advertised == servable for every advertised part.
    let parts = part_uris(&body);
    assert!(!parts.is_empty(), "body: {body}");
    for uri in &parts {
        let Some(ResourceFile::Part(PartFile {
            number: seq,
            index: idx,
            ..
        })) = ResourceFile::parse(uri, Container::MpegTs)
        else {
            panic!("advertised part URI {uri} must parse under MpegTs");
        };
        match resolve_now(&origin, HlsRequest::Resource { name: uri.clone() }) {
            EgressResponse::Ready {
                body: HlsBody::Resource(bytes),
                ..
            } => {
                assert_eq!(bytes, Bytes::from(vec![idx.value() as u8; 4]));
                assert_eq!(seq, 2);
            }
            other => panic!("expected Ready for {uri}, got {other:?}"),
        }
    }

    // A blocking request for a `.ts` part not yet produced must Await,
    // then resolve once produced -- the same guarantee the pre-#873
    // fMP4-only test proves, now exercised over the `.ts` URI scheme.
    let deadline = stage::Instant::from_nanos(5_000_000_000);
    let policy = AwaitPolicy::new(deadline);
    let pending = origin.resolve(
        HlsRequest::Resource {
            name: "part-1-7-2.2.ts".to_string(),
        },
        stage::Instant::from_nanos(0),
        policy,
    );
    assert!(
        matches!(pending, EgressResponse::Await { .. }),
        "expected Await before the part exists, got {pending:?}"
    );

    let listener = trunk.listen().expect("listener slot available");
    let woken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let woken2 = std::sync::Arc::clone(&woken);
    let waiter = std::thread::spawn(move || {
        let ok = listener.wait_deadline(Instant::now() + Duration::from_secs(60));
        woken2.store(ok, std::sync::atomic::Ordering::SeqCst);
    });
    part(&writer, 2, 2, false);
    waiter.join().expect("waiter thread must not panic");
    assert!(
        woken.load(std::sync::atomic::Ordering::SeqCst),
        "Trunk::listen() must wake once publish_part lands"
    );

    match origin.resolve(
        HlsRequest::Resource {
            name: "part-1-7-2.2.ts".to_string(),
        },
        stage::Instant::from_nanos(1),
        policy,
    ) {
        EgressResponse::Ready {
            body: HlsBody::Resource(bytes),
            ..
        } => assert_eq!(bytes, Bytes::from(vec![2u8; 4])),
        other => panic!("expected Ready once produced, got {other:?}"),
    }
}

/// RFC 8216bis §8's opening rule: a playlist that triggers no version
/// row at all is version-1 compatible and need not carry the tag. Kept
/// as its own case (rather than as the `MpegTs` cells' only version
/// check, which made those assertions vacuous) because an integral
/// `#EXTINF` is a real, if unusual, shape.
///
/// MUTATION VERIFIED (issue #873): making `HlsOriginConfig::with_container`
/// a no-op makes this fail with `left: Some(6), right: None` -- the
/// mutated build emits `#EXT-X-MAP`, which trips §8 row 6. Recompiled
/// and re-run to confirm, then reverted.
#[test]
fn mpegts_classic_integral_extinf_emits_no_version_tag() {
    let (_trunk, origin, writer) = make_origin_with(Container::MpegTs, None);
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let body = render_body(&origin);
    // A whole number of seconds renders as an integer, so the playlist
    // genuinely contains no floating-point EXTINF value -- §8 row 3
    // does not fire, and omitting `EXT-X-VERSION` is honest rather than
    // a lie to a v1/v2 client. (`broadcast-hls` used to render `4.000`
    // here while still reporting no version requirement; fixed in the
    // same PR as this test.)
    assert!(body.contains("#EXTINF:4,"), "body: {body}");
    assert!(!body.contains("4.000"), "body: {body}");
    assert_eq!(
        assert_version_matches_broadcast_hls_derivation(&body),
        None,
        "nothing in this playlist triggers an RFC 8216bis §8 row: {body}"
    );
}

/// LL-HLS directives carry no RFC 8216bis §8 version requirement of
/// their own -- the finding that killed the old hardcoded
/// `EXT-X-VERSION:9`. Enabling low latency must therefore not change
/// the derived version for otherwise-identical content.
#[test]
fn low_latency_does_not_raise_the_derived_version() {
    let (_t1, classic, w1) = make_origin_with(Container::MpegTs, None);
    seg(&w1, 1, Duration::from_secs_f64(4.004), false);
    let classic_version = assert_version_present_and_matches_derivation(&render_body(&classic));

    let (_t2, low_latency, w2) = make_origin_with(Container::MpegTs, Some(500));
    seg(&w2, 1, Duration::from_secs_f64(4.004), false);
    part(&w2, 2, 0, true);
    let ll_body = render_body(&low_latency);
    assert!(ll_body.contains("#EXT-X-PART:"), "body: {ll_body}");
    assert_eq!(
        assert_version_present_and_matches_derivation(&ll_body),
        classic_version,
        "enabling low latency must not raise the derived version"
    );
}

#[test]
fn fmp4_classic_map_present_no_ll_tags() {
    let (_trunk, origin, writer) = make_origin_with(Container::Fmp4, None);
    origin.set_init(vec![0xBBu8; 8]);
    // Fractional, so §8 row 3 fires alongside row 6 (EXT-X-MAP without
    // EXT-X-I-FRAMES-ONLY). `max(6, 3) = 6`, so the rendered value is
    // unchanged -- this removes the ambiguity of an integral EXTINF
    // leaving row 3 entirely untested here.
    seg(&writer, 1, Duration::from_secs_f64(4.004), false);

    let body = render_body(&origin);
    assert!(
        body.contains("#EXT-X-MAP:URI=\"init-1-7-1.mp4\""),
        "body: {body}"
    );
    assert!(!body.contains("#EXT-X-PART"), "body: {body}");
    assert!(!body.contains("#EXT-X-SERVER-CONTROL"), "body: {body}");
    assert!(!body.contains("#EXT-X-PRELOAD-HINT"), "body: {body}");
    assert!(body.contains("seg-1-7-1.m4s"), "body: {body}");
    assert_version_present_and_matches_derivation(&body);

    // advertised == servable, including the init segment the MAP names.
    match resolve_now(
        &origin,
        HlsRequest::Resource {
            name: "init-1.mp4".to_string(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Resource(bytes),
            ..
        } => assert_eq!(bytes, Bytes::from(vec![0xBBu8; 8])),
        other => panic!("expected Ready(init), got {other:?}"),
    }
    for uri in segment_uris(&body) {
        let Some(ResourceFile::Segment(SegmentFile {
            number: seq,
            instance: Some(_),
            ..
        })) = ResourceFile::parse(&uri, Container::Fmp4)
        else {
            panic!("expected an instance-named Segment resource for {uri}");
        };
        match resolve_now(&origin, HlsRequest::Resource { name: uri.clone() }) {
            EgressResponse::Ready {
                body: HlsBody::Resource(bytes),
                ..
            } => assert_eq!(bytes, Bytes::from(vec![seq as u8; 8])),
            other => panic!("expected Ready for {uri}, got {other:?}"),
        }
    }
}

/// Regression guard (issue #873, matrix cell 4): the pre-#873 default
/// shape (`Fmp4` + low-latency) must render unchanged.
#[test]
fn fmp4_low_latency_existing_behaviour_preserved() {
    let (_trunk, origin, writer) = make_origin_with(Container::Fmp4, Some(500));
    origin.set_init(vec![0xAAu8; 8]);
    // Fractional for the same reason as the Fmp4-classic cell above.
    seg(&writer, 1, Duration::from_secs_f64(4.004), false);
    part(&writer, 2, 0, true);
    part(&writer, 2, 1, false);

    let body = render_body(&origin);
    assert!(
        body.contains("#EXT-X-MAP:URI=\"init-1-7-1.mp4\""),
        "body: {body}"
    );
    assert!(body.contains("#EXT-X-PART-INF"), "body: {body}");
    assert!(body.contains("#EXT-X-SERVER-CONTROL"), "body: {body}");
    assert!(body.contains("#EXT-X-PRELOAD-HINT"), "body: {body}");
    assert!(body.contains("seg-1-7-1.m4s"), "body: {body}");
    assert!(body.contains("part-1-7-2.0.m4s"), "body: {body}");
    assert!(!body.contains(".ts\""), "body: {body}");
    assert_version_present_and_matches_derivation(&body);

    match resolve_now(
        &origin,
        HlsRequest::Resource {
            name: "init-1.mp4".to_string(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Resource(bytes),
            ..
        } => assert_eq!(bytes, Bytes::from(vec![0xAAu8; 8])),
        other => panic!("expected Ready(init), got {other:?}"),
    }
    for uri in segment_uris(&body) {
        let Some(ResourceFile::Segment(SegmentFile {
            number: seq,
            instance: Some(_),
            ..
        })) = ResourceFile::parse(&uri, Container::Fmp4)
        else {
            panic!("expected an instance-named Segment resource for {uri}");
        };
        match resolve_now(&origin, HlsRequest::Resource { name: uri.clone() }) {
            EgressResponse::Ready {
                body: HlsBody::Resource(bytes),
                ..
            } => assert_eq!(bytes, Bytes::from(vec![seq as u8; 8])),
            other => panic!("expected Ready for {uri}, got {other:?}"),
        }
    }
    for uri in part_uris(&body) {
        let Some(ResourceFile::Part(PartFile { index: idx, .. })) =
            ResourceFile::parse(&uri, Container::Fmp4)
        else {
            panic!("advertised part URI {uri} must parse under Fmp4");
        };
        match resolve_now(&origin, HlsRequest::Resource { name: uri.clone() }) {
            EgressResponse::Ready {
                body: HlsBody::Resource(bytes),
                ..
            } => assert_eq!(bytes, Bytes::from(vec![idx.value() as u8; 4])),
            other => panic!("expected Ready for {uri}, got {other:?}"),
        }
    }
}

/// MUTATION VERIFIED (issue #873): making `HlsOriginConfig::with_container`
/// a no-op makes every origin behave as `Fmp4`, so `init-1.mp4` under a
/// nominally-`MpegTs` origin resolves `Ready` instead of `NotFound` --
/// this test's final assertion fails. Recompiled and re-run to confirm,
/// then reverted.
#[test]
fn cross_container_refusal_mp4_init_under_mpegts_not_found() {
    let (_trunk, origin, _writer) = make_origin_with(Container::MpegTs, None);
    // Still callable (documented no-op) -- the bytes are simply never
    // advertised or served under `MpegTs`.
    origin.set_init(vec![0xCCu8; 8]);
    assert_eq!(
        resolve_now(
            &origin,
            HlsRequest::Resource {
                name: "init-1.mp4".to_string(),
            }
        ),
        EgressResponse::NotFound
    );
}

/// The required values are [`HlsOriginConfig::for_profile`] arguments, so a
/// "required field was never set" build error is unrepresentable; the
/// remaining checks still bite on invalid values.
#[test]
fn new_rejects_an_invalid_required_value() {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    match HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(0),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000),
    ) {
        Err(e) => assert_eq!(e, HlsOriginBuildError::InvalidTargetDuration),
        Ok(_) => panic!("expected an error: target_duration_secs must be positive"),
    }
    match HlsOrigin::new(
        HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            Arc::clone(&trunk),
            core::time::Duration::from_secs(4),
            nz(4),
            7,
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
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_cached_renders(16)
        .with_init_history(8)
        .with_max_frame_rate_millihertz(300_000)
        .with_low_latency(Duration::ZERO),
    ) {
        Err(e) => assert_eq!(e, HlsOriginBuildError::ZeroPartTarget),
        Ok(_) => panic!("expected an error: a zero part target is invalid"),
    }
}

#[test]
fn container_label_and_display() {
    assert_eq!(Container::Fmp4.name(), "fmp4");
    assert_eq!(Container::MpegTs.name(), "mpeg-ts");
    assert_eq!(Container::Fmp4.to_string(), "fmp4");
    assert_eq!(Container::default(), Container::Fmp4);
}

// --- issue #900: `closed_segments()` — the snapshot multimux's DVR
//     catch-up serving merges with its on-disk archive ---

/// MUTATION VERIFIED: changing `Window::push`'s
/// `start: timed_metadata::MediaTime::from_90khz_ticks(..)` to `MediaTime::from_90khz_ticks(0)` makes this
/// test's `assert_eq!(snapshot[1].start, MediaTime::from_90khz_ticks(360_003))` fail — `closed_segments()` would then
/// report every segment as starting at time zero, which is exactly the
/// bug that would make a caller's time-based catch-up window (issue
/// #900) unable to tell segments apart. Recompiled and re-run to
/// confirm the failure, then reverted.
#[test]
fn closed_segments_snapshot_matches_published_segments_ascending() {
    let (_trunk, origin, writer) = make_origin();
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(vec![1u8; 8]),
            SegmentSeq::new(1),
            Duration::from_secs_f64(4.0),
            stage::Instant::from_nanos(0),
            false,
        ))
        .unwrap();
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(vec![2u8; 8]),
            SegmentSeq::new(2),
            Duration::from_secs_f64(4.0),
            stage::Instant::from_nanos(4_000_000_000),
            true,
        ))
        .unwrap();

    let snapshot = origin.closed_segments();
    assert_eq!(snapshot.len(), 2);
    assert_eq!(snapshot[0].sequence_number, SegmentSeq::new(1));
    assert_eq!(
        snapshot[0].start,
        timed_metadata::MediaTime::from_90khz_ticks(0)
    );
    assert!(!snapshot[0].discontinuous);
    assert_eq!(snapshot[1].sequence_number, SegmentSeq::new(2));
    assert_eq!(
        snapshot[1].start,
        timed_metadata::MediaTime::from_90khz_ticks(360_003)
    );
    assert!(snapshot[1].discontinuous);
}

/// The sequence numbers a media playlist starts at, how many segments it
/// lists and how long they last together, after each of `lasts_ms`.
fn windows(window: usize, lasts_ms: &[u64]) -> Vec<(u64, usize, u64)> {
    let trunk = Trunk::new(test_harness::plane::trunk_config().with_segment_capacity(nz(8)));
    let writer = trunk.segment_writer().expect("first segment writer");
    let origin = HlsOrigin::new(HlsOriginConfig::for_profile(
        broadcast_core::Profile::Headend,
        Arc::clone(&trunk),
        Duration::from_secs(2),
        nz(window),
        7,
        isobmff::Limits::for_profile(broadcast_core::Profile::Headend),
    ))
    .expect("an origin");
    let after = |(n, ms): (usize, &u64)| {
        seg(&writer, n as u32 + 1, Duration::from_millis(*ms), n == 0);
        let body = render_body(&origin);
        let first = body
            .lines()
            .find_map(|l| l.strip_prefix("#EXT-X-MEDIA-SEQUENCE:"));
        let first: usize = first.expect("a first number").parse().expect("a number");
        let count = body.matches("#EXTINF").count();
        let skipped = body.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1");
        assert_eq!(
            skipped,
            first > 1,
            "the first segment is a discontinuity: {body}"
        );
        let listed = &lasts_ms[first - 1..first - 1 + count];
        (first as u64, count, listed.iter().sum())
    };
    lasts_ms.iter().enumerate().map(after).collect()
}

/// RFC 8216bis section 6.2.2: no segment goes while the playlist would last
/// less than three times its target duration without it.
#[test]
fn a_window_of_short_segments_lasts_three_target_durations() {
    let mut lasts_ms = vec![2000; 5];
    lasts_ms.extend([400; 60]);
    let windows = windows(4, &lasts_ms);
    for (n, (_, count, lasts)) in windows.iter().enumerate().skip(4) {
        assert!(*lasts >= 6000, "{lasts} ms after segment {}", n + 1);
        assert!(*count <= 15, "{count} segments");
    }
    assert_eq!(windows.last(), Some(&(51, 15, 6000)));
}

#[test]
fn a_window_of_segments_as_long_as_the_target_holds_as_many_as_configured() {
    for window in [3, 6] {
        let last = windows(window, &[2000; 20]).pop();
        assert_eq!(
            last,
            Some((21 - window as u64, window, window as u64 * 2000))
        );
    }
}

#[test]
fn segments_without_duration_do_not_let_the_window_grow() {
    let mut lasts_ms = vec![2000; 2];
    lasts_ms.extend([0; 100]);
    let windows = windows(4, &lasts_ms);
    assert!(
        windows.iter().all(|(_, count, _)| *count <= 4),
        "{windows:?}"
    );
}

/// A segment evicted from the window (beyond `window_segments`
/// capacity) no longer appears in the snapshot — `closed_segments()`
/// reports the *advertised* window, the same one `render_playlist`
/// renders, not every segment ever published.
#[test]
fn closed_segments_reflects_window_eviction() {
    let (_trunk, origin, writer) = make_origin(); // window_segments = 4
    for seq in 1..=5 {
        seg(&writer, seq, Duration::from_secs_f64(4.0), false);
    }
    let snapshot = origin.closed_segments();
    let seqs: Vec<u32> = snapshot.iter().map(|s| s.sequence_number.value()).collect();
    assert_eq!(
        seqs,
        vec![2, 3, 4, 5],
        "oldest segment 1 must have rolled off"
    );
}

fn window_entry(seq: u32, tag: u8, discontinuous: bool) -> SegmentEntry {
    SegmentEntry::new(
        Bytes::from(vec![tag; 4]),
        SegmentSeq::new(seq),
        Duration::from_secs(4),
        stage::Instant::from_nanos(0),
        discontinuous,
    )
}

fn window_seqs(w: &Window) -> Vec<(u32, bool)> {
    w.segments
        .iter()
        .map(|s| (s.sequence_number.value(), s.discontinuous))
        .collect()
}

// r09-W11: the Trunk's `publish_segment` refuses a decreasing number, but
// the window must not depend on that: a repeat or decrease clears it
// instead of holding two entries under one number (the old `bytes_of`
// served the stale one).
#[test]
fn window_restarts_on_a_repeated_or_decreasing_sequence_number() {
    let mut w = Window::new(nz(6));
    w.push(
        window_entry(5, 0xA5, false),
        Generation::new(1),
        None,
        None,
        None,
        Duration::from_secs(1),
    );
    w.push(
        window_entry(6, 0xA6, true),
        Generation::new(1),
        None,
        None,
        None,
        Duration::from_secs(1),
    );
    assert_eq!(window_seqs(&w), vec![(5, false), (6, true)]);

    // Decrease: 3 after 6.
    w.push(
        window_entry(3, 0xB3, false),
        Generation::new(1),
        None,
        None,
        None,
        Duration::from_secs(1),
    );
    assert_eq!(window_seqs(&w), vec![(3, true)]);
    // The discontinuous 6 rolled off the front.
    assert_eq!(w.discontinuity_sequence, 1);
    assert_eq!(
        w.bytes_of(SegmentSeq::new(3)),
        Some(Bytes::from(vec![0xB3; 4]))
    );
    assert_eq!(w.bytes_of(SegmentSeq::new(5)), None);
    assert_eq!(w.bytes_of(SegmentSeq::new(6)), None);

    // Repeat: 3 again with different bytes replaces, never duplicates.
    w.push(
        window_entry(3, 0xC3, false),
        Generation::new(1),
        None,
        None,
        None,
        Duration::from_secs(1),
    );
    assert_eq!(window_seqs(&w), vec![(3, true)]);
    assert_eq!(
        w.bytes_of(SegmentSeq::new(3)),
        Some(Bytes::from(vec![0xC3; 4]))
    );
}

// Hostile edge: the largest sequence number has no successor; a repeat of
// it must restart the window, not overflow `last + 1`.
#[test]
fn window_handles_u32_max_sequence_numbers() {
    let mut w = Window::new(nz(4));
    w.push(
        window_entry(u32::MAX - 1, 1, false),
        Generation::new(1),
        None,
        None,
        None,
        Duration::from_secs(1),
    );
    w.push(
        window_entry(u32::MAX, 2, false),
        Generation::new(1),
        None,
        None,
        None,
        Duration::from_secs(1),
    );
    assert_eq!(
        window_seqs(&w),
        vec![(u32::MAX - 1, false), (u32::MAX, false)]
    );
    w.push(
        window_entry(u32::MAX, 3, false),
        Generation::new(1),
        None,
        None,
        None,
        Duration::from_secs(1),
    );
    assert_eq!(window_seqs(&w), vec![(u32::MAX, true)]);
    assert_eq!(
        w.bytes_of(SegmentSeq::new(u32::MAX)),
        Some(Bytes::from(vec![3; 4]))
    );
}

#[test]
fn window_capacity_is_never_below_three_segments() {
    let mut w = Window::new(nz(1));
    for seq in 1..=5 {
        w.push(
            window_entry(seq, 0, false),
            Generation::new(1),
            None,
            None,
            None,
            Duration::from_secs(1),
        );
    }
    assert_eq!(window_seqs(&w), vec![(3, false), (4, false), (5, false)]);
}

/// A measured peak bitrate above `u32::MAX` must surface as the typed
/// [`HlsMasterError::BandwidthOverflow`] (was an untyped `String`).
#[test]
fn master_playlist_reports_typed_bandwidth_overflow() {
    let (_trunk, origin, writer) = make_origin();
    // 8 bytes (64 bits) in 10 ns = 6.4e9 b/s > u32::MAX.
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(vec![1u8; 8]),
            SegmentSeq::new(1),
            Duration::from_nanos(10),
            stage::Instant::from_nanos(0),
            false,
        ))
        .unwrap();
    assert_eq!(
        origin.master_playlist("media.m3u8"),
        Err(HlsMasterError::BandwidthOverflow {
            bandwidth: 6_400_000_000
        })
    );
}

#[test]
fn segment_bandwidth_is_rounded_up_and_rejects_degenerate_input() {
    // 1001 B * 8 / 3 s = 2669.33 -> 2670.
    assert_eq!(
        segment_bandwidth_bps(1001, Duration::from_secs(3)),
        Some(2670)
    );
    // Exact division stays exact.
    assert_eq!(
        segment_bandwidth_bps(1_500_000, Duration::from_secs(1)),
        Some(12_000_000)
    );
    // Zero duration: nothing to measure.
    assert_eq!(segment_bandwidth_bps(10, Duration::ZERO), None);
    // A one-nanosecond segment of huge size overflows u64 b/s.
    assert_eq!(
        segment_bandwidth_bps(usize::MAX, Duration::from_nanos(1)),
        None
    );
}

#[test]
fn bytes_of_addresses_exactly_the_matching_entry() {
    let mut w = Window::new(nz(6));
    for (seq, tag) in [(5u32, 0x15u8), (6, 0x16), (7, 0x17)] {
        w.push(
            window_entry(seq, tag, false),
            Generation::new(1),
            None,
            None,
            None,
            Duration::from_secs(1),
        );
    }
    assert_eq!(
        w.bytes_of(SegmentSeq::new(5)),
        Some(Bytes::from(vec![0x15; 4]))
    );
    assert_eq!(
        w.bytes_of(SegmentSeq::new(6)),
        Some(Bytes::from(vec![0x16; 4]))
    );
    assert_eq!(
        w.bytes_of(SegmentSeq::new(7)),
        Some(Bytes::from(vec![0x17; 4]))
    );
    assert_eq!(w.bytes_of(SegmentSeq::new(4)), None);
    assert_eq!(w.bytes_of(SegmentSeq::new(8)), None);
    assert_eq!(w.bytes_of(SegmentSeq::new(u32::MAX)), None);
}

// --- r09-O4 / T6 (#1089, #1134): lock discipline ---------------------

fn segment_request(name: &str) -> HlsRequest {
    HlsRequest::Resource {
        name: name.to_string(),
    }
}

/// With nothing published since the last drain, a request must not need
/// the cursor lock. Holding that lock from the test thread makes the old
/// always-drain code block (the request thread then misses the timeout).
#[test]
fn a_request_with_nothing_new_does_not_take_the_cursor_lock() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    assert!(matches!(
        resolve_now(&origin, segment_request("seg-1-7-1.m4s")),
        EgressResponse::Ready { .. }
    ));

    let guard = locked(&origin.cursor);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| {
            let _ = tx.send(resolve_now(&origin, segment_request("seg-1-7-1.m4s")));
        });
        let got = rx.recv_timeout(Duration::from_secs(10));
        drop(guard); // always release, so the scope can join
        assert!(
            matches!(got, Ok(EgressResponse::Ready { .. })),
            "request blocked on the cursor lock: {got:?}"
        );
    });
}

/// The skip never hides a real publish: a segment closed after the last
/// drain is served by the very next request.
#[test]
fn a_segment_published_after_a_drain_is_served_by_the_next_request() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    assert!(matches!(
        resolve_now(&origin, segment_request("seg-1-7-1.m4s")),
        EgressResponse::Ready { .. }
    ));
    assert_eq!(
        resolve_now(&origin, segment_request("seg-1-7-2.m4s")),
        EgressResponse::NotFound
    );
    seg(&writer, 2, Duration::from_secs_f64(4.0), false);
    assert!(matches!(
        resolve_now(&origin, segment_request("seg-1-7-2.m4s")),
        EgressResponse::Ready { .. }
    ));
}

/// A panic while some thread held an origin lock must not become a panic
/// in every later request.
#[test]
fn a_poisoned_lock_does_not_cascade_into_later_requests() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    std::thread::scope(|s| {
        let origin = &origin;
        for which in 0..4 {
            let handle = s.spawn(move || {
                // Hold one of the origin's mutexes across a panic.
                match which {
                    0 => drop(origin.window.lock().map(|_g| panic!("poison window"))),
                    1 => drop(origin.cursor.lock().map(|_g| panic!("poison cursor"))),
                    2 => drop(origin.init.lock().map(|_g| panic!("poison init"))),
                    _ => drop(origin.codecs.lock().map(|_g| panic!("poison codecs"))),
                }
            });
            assert!(handle.join().is_err(), "setup thread {which} must panic");
        }
    });
    assert!(origin.window.is_poisoned());
    assert!(origin.cursor.is_poisoned());
    assert!(origin.init.is_poisoned());
    assert!(origin.codecs.is_poisoned());
    // Every public entry point still answers.
    seg(&writer, 2, Duration::from_secs_f64(4.0), false);
    assert_eq!(origin.closed_segments().len(), 2);
    assert!(origin.init_bytes().is_some());
    assert!(origin.master_playlist("media.m3u8").is_ok());
    origin.set_init(vec![0xCC; 8]);
    assert!(render_body(&origin).contains("seg-1-7-2.m4s"));
    assert!(matches!(
        resolve_now(&origin, segment_request("seg-1-7-1.m4s")),
        EgressResponse::Ready { .. }
    ));
}
const CONCURRENT_RENDERERS: usize = 64;

fn render_media(origin: &HlsOrigin) -> String {
    origin
        .render_playlist(DEFAULT_TRACK_ID, None)
        .expect("playlist renders")
}

/// #2526: concurrent requests at one stamp share one render.
#[test]
fn concurrent_playlist_requests_at_one_key_render_once() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    seg(&writer, 2, Duration::from_secs_f64(4.0), false);
    let origin = Arc::new(origin);
    let barrier = Arc::new(std::sync::Barrier::new(CONCURRENT_RENDERERS));

    let bodies: Vec<String> = (0..CONCURRENT_RENDERERS)
        .map(|_| {
            let (origin, barrier) = (Arc::clone(&origin), Arc::clone(&barrier));
            std::thread::spawn(move || {
                barrier.wait();
                render_media(&origin)
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|handle| handle.join().expect("renderer thread"))
        .collect();

    assert_eq!(
        origin.renders.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "one render serves every concurrent request at the same stamp"
    );
    assert!(bodies.iter().all(|body| *body == bodies[0]));
}

/// #2526: a publish changes the stamp, so the cached playlist is not
/// served for the new state.
#[test]
fn a_publish_invalidates_the_cached_playlist() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    let before = render_media(&origin);
    assert_eq!(render_media(&origin), before);
    assert_eq!(origin.renders.load(std::sync::atomic::Ordering::Relaxed), 1);

    part(&writer, 2, 0, true);
    let with_part = render_media(&origin);
    assert_ne!(with_part, before, "a new part must change the playlist");

    seg(&writer, 2, Duration::from_secs_f64(4.0), false);
    let with_segment = render_media(&origin);
    assert_ne!(with_segment, with_part);
    assert_eq!(origin.renders.load(std::sync::atomic::Ordering::Relaxed), 3);
}

/// #2526: `is_warm` is false until the window has been drained, and
/// `prepare` makes it true; a segment publish makes it false again.
#[test]
fn is_warm_tracks_the_drained_head() {
    let (_trunk, origin, writer) = make_origin();
    let request = HlsRequest::Playlist {
        track_id: DEFAULT_TRACK_ID,
        query: BlockingQuery::default(),
    };
    assert!(!origin.is_warm(&request), "nothing drained yet");
    origin.prepare(request.clone());
    assert!(origin.is_warm(&request));
    seg(&writer, 1, Duration::from_secs_f64(4.0), false);
    assert!(!origin.is_warm(&request), "a new segment is undrained");
    origin.prepare(request.clone());
    assert!(origin.is_warm(&request));
}

#[cfg(test)]
mod origin_presets {
    use crate::server::engine::*;
    use broadcast_core::Profile;

    fn config(profile: Profile) -> HlsOriginConfig {
        HlsOriginConfig::for_profile(
            profile,
            Trunk::new(test_harness::plane::trunk_config()),
            Duration::from_secs(4),
            NonZeroUsize::new(4).expect("nonzero"),
            7,
            isobmff::Limits::for_profile(profile),
        )
    }

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        let embedded = config(Profile::Embedded);
        assert_eq!(embedded.max_frame_rate_millihertz, 300_000);
        let device = config(Profile::Device);
        assert_eq!(device.max_frame_rate_millihertz, 300_000);
        let server = config(Profile::Server);
        assert_eq!(server.max_cached_renders, 16);
        assert_eq!(server.init_history, 8);
        assert_eq!(server.max_frame_rate_millihertz, 300_000);
        let headend = config(Profile::Headend);
        assert_eq!(headend.max_cached_renders, 16);
        assert_eq!(headend.init_history, 8);
        assert_eq!(headend.max_frame_rate_millihertz, 300_000);
    }

    #[test]
    fn origin_caps_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let c = config(p);
            (c.max_cached_renders, c.init_history)
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].0 <= w[1].0 && w[0].1 <= w[1].1)
        );
    }
}

#[cfg(test)]
mod audio_rendition_validation_tests {
    use crate::server::engine::*;

    fn decl(group: &str, name: &str, language: &str, uri: &str) -> AudioRenditionDecl {
        AudioRenditionDecl {
            group_id: group.to_owned(),
            name: name.to_owned(),
            language: language.to_owned(),
            uri: uri.to_owned(),
            default: true,
            autoselect: true,
            channels: None,
            characteristics: Vec::new(),
        }
    }

    #[test]
    fn strict_reports_first_failing_field_in_declaration_order() {
        let mut bad = decl("a", "n", "en", "u");
        bad.name.clear();
        bad.language.clear();
        bad.uri.clear();
        assert_eq!(
            validate_audio_renditions(&[bad]),
            Err(HlsOriginBuildError::EmptyAudioRenditionName)
        );
    }

    #[test]
    fn relaxed_allows_empty_name_language_and_keeps_structural_rules() {
        let mut ok = decl("a", "", "", "u");
        assert_eq!(validate_audio_renditions_relaxed(&[ok.clone()]), Ok(()));
        ok.uri.clear();
        assert_eq!(
            validate_audio_renditions_relaxed(&[ok]),
            Err(HlsOriginBuildError::EmptyAudioRenditionUri)
        );
    }
}

/// The parts of a segment that opens a new timeline are listed behind its
/// `EXT-X-DISCONTINUITY` before the segment closes, and it stays one tag after.
#[test]
fn the_open_segment_carries_its_discontinuity() {
    let (_trunk, origin, writer) = make_origin();
    seg(&writer, 1, Duration::from_secs(2), false);
    writer.publish_part(
        PartEntry::new(
            vec![0u8; 8],
            SegmentSeq::new(2),
            PartIndex::new(0),
            Duration::from_millis(500),
            true,
        )
        .with_discontinuous(true),
    );
    let tags = |body: &str| body.matches("#EXT-X-DISCONTINUITY\n").count();
    let media_body = |origin: &HlsOrigin| {
        let request = HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        };
        match resolve_now(origin, request) {
            EgressResponse::Ready {
                body: HlsBody::Playlist(m),
                ..
            } => m,
            other => panic!("expected Ready(Playlist), got {other:?}"),
        }
    };
    let open = media_body(&origin);
    assert_eq!(tags(&open), 1, "{open}");
    assert!(
        open.find("#EXT-X-DISCONTINUITY\n") < open.find("#EXT-X-PART:"),
        "{open}"
    );
    seg(&writer, 2, Duration::from_secs(2), true);
    let closed = media_body(&origin);
    assert_eq!(tags(&closed), 1, "{closed}");
}

// --- EXT-X-DATERANGE retained while its range goes on (RFC 8216bis §6.2.1) ---

/// A date range that starts in one segment and lasts across several keeps
/// being listed after the segment it came in rolls off the window, until its
/// range has ended before the window's start.
#[test]
fn a_daterange_whose_range_goes_on_stays_listed_after_its_segment_leaves() {
    use timed_metadata::event::{EventKind, SourcePayload};
    use timed_metadata::{MediaDuration, TimedEvent};

    let (trunk, origin, writer) = make_origin();
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });
    // An hour-long range announced in segment 1 (0..4 s of the timeline).
    let long = TimedEvent::new(
        EventKind::BreakStart,
        SourcePayload::Scte35 {
            raw: vec![0xFC, 0x30, 0x21],
        },
    )
    .with_id(7)
    .with_at(MediaTime::from_90khz_ticks(0))
    .with_duration(MediaDuration::from_90khz_ticks(3600 * 90_000));
    let trunk_writer = trunk.writer().expect("trunk writer");
    trunk_writer.publish_event(long, EventAnchor::Media(MediaTime::from_90khz_ticks(0)));
    writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
    writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(4 * 90_000));
    for seq in 1..=12u32 {
        writer.note_segment_start(
            SegmentSeq::new(seq + 1),
            MediaTime::from_90khz_ticks(u64::from(seq) * 4 * 90_000),
        );
        seg(&writer, seq, Duration::from_secs(4), false);
    }
    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    assert!(
        body.contains("#EXT-X-DATERANGE:ID=\"7\""),
        "the hour-long range is still running:\n{body}"
    );
}

/// A date range with an unknown duration (only a PLANNED-DURATION) never ends
/// (RFC 8216bis §4.4.5.1), so it stays listed even after its segment leaves the
/// window.
#[test]
fn a_daterange_with_unknown_duration_never_ends() {
    use timed_metadata::event::{EventKind, SourcePayload};
    use timed_metadata::{MediaDuration, TimedEvent};

    let (trunk, origin, writer) = make_origin();
    writer.set_time_anchor(TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 1_000_000_000_000,
    });
    let short = TimedEvent::new(
        EventKind::BreakStart,
        SourcePayload::Scte35 {
            raw: vec![0xFC, 0x30, 0x21],
        },
    )
    .with_id(9)
    .with_at(MediaTime::from_90khz_ticks(0))
    .with_duration(MediaDuration::from_90khz_ticks(4 * 90_000));
    let trunk_writer = trunk.writer().expect("trunk writer");
    trunk_writer.publish_event(short, EventAnchor::Media(MediaTime::from_90khz_ticks(0)));
    writer.note_segment_start(SegmentSeq::new(1), MediaTime::from_90khz_ticks(0));
    writer.note_segment_start(SegmentSeq::new(2), MediaTime::from_90khz_ticks(4 * 90_000));
    for seq in 1..=12u32 {
        writer.note_segment_start(
            SegmentSeq::new(seq + 1),
            MediaTime::from_90khz_ticks(u64::from(seq) * 4 * 90_000),
        );
        seg(&writer, seq, Duration::from_secs(4), false);
    }
    let body = match resolve_now(
        &origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery::default(),
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(m),
            ..
        } => m,
        other => panic!("expected Ready(Playlist), got {other:?}"),
    };
    assert!(
        body.contains("#EXT-X-DATERANGE:ID=\"9\""),
        "the planned duration is not an end:\n{body}"
    );
}
