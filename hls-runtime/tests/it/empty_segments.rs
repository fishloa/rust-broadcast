#![cfg(feature = "std")]
//! Time the source did not deliver is stated as segments without bytes (a
//! byte-less `SegmentEntry` with a real duration, several in a row
//! possible). The origin must keep the time and the numbering, mark such a
//! segment `EXT-X-GAP` and never answer its requests with an empty body.
//!
//! Spec: RFC 8216bis §4.4.4.7 (`EXT-X-GAP`, `private/specs-verified/hls/ietf/rfc8216bis-playlists.md`),
//! §4.4.3.2 (`EXT-X-MEDIA-SEQUENCE`), §6.2.5.1 (Playlist Delta Updates).

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_hls::{MediaPlaylist, PartIndex};
use bytes::Bytes;
use hls_runtime::server::{
    BlockingQuery, DEFAULT_TRACK_ID, HlsBody, HlsOrigin, HlsOriginConfig, HlsRequest, SkipDirective,
};
use media_plane::egress::{AwaitPolicy, EgressResponse, ServedEgress};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{PartEntry, SegmentEntry, SegmentWriter, Trunk};
use test_harness::values::nz;

const SEGMENT_SECS: u64 = 4;
const NORMAL: u8 = 0xAB;

fn setup(
    low_latency: bool,
    window: usize,
    container: transmux::Container,
) -> (Arc<Trunk>, HlsOrigin, SegmentWriter) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(8))
            .with_segment_capacity(nz(window))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.segment_writer().expect("writer");
    let mut config = HlsOriginConfig::for_profile(
        broadcast_core::Profile::Headend,
        Arc::clone(&trunk),
        Duration::from_secs(SEGMENT_SECS),
        nz(window),
        7,
        test_harness::isobmff_limits(),
    )
    .with_max_cached_renders(16)
    .with_init_history(8)
    .with_max_frame_rate_millihertz(300_000)
    .with_container(container);
    if low_latency {
        config = config.with_low_latency(Duration::from_millis(500));
    }
    let origin = HlsOrigin::new(config).expect("origin");
    origin.set_init(vec![0xAAu8; 8]);
    (trunk, origin, writer)
}

fn publish(writer: &SegmentWriter, seq: u32, empty: bool) {
    let bytes = if empty {
        Bytes::new()
    } else {
        Bytes::from(vec![NORMAL; 8])
    };
    writer
        .publish_segment(SegmentEntry::new(
            bytes,
            SegmentSeq::new(seq),
            Duration::from_secs(SEGMENT_SECS),
            Instant::from_nanos(0),
            false,
        ))
        .expect("monotonic sequence");
}

fn publish_part(writer: &SegmentWriter, seg: u32, idx: u32) {
    writer.publish_part(PartEntry::new(
        Bytes::from(vec![NORMAL; 4]),
        SegmentSeq::new(seg),
        PartIndex::new(idx),
        Duration::from_millis(500),
        idx == 0,
    ));
}

fn publish_all(writer: &SegmentWriter, pattern: &[bool]) {
    for (seq, empty) in (1u32..).zip(pattern) {
        publish(writer, seq, *empty);
    }
}

fn resolve(origin: &HlsOrigin, request: HlsRequest) -> EgressResponse<HlsBody> {
    origin.resolve(
        request,
        Instant::from_nanos(0),
        AwaitPolicy::new(Instant::from_nanos(0)),
    )
}

fn playlist_text(origin: &HlsOrigin, skip: Option<SkipDirective>) -> String {
    match resolve(
        origin,
        HlsRequest::Playlist {
            track_id: DEFAULT_TRACK_ID,
            query: BlockingQuery {
                hls_skip: skip,
                ..BlockingQuery::default()
            },
        },
    ) {
        EgressResponse::Ready {
            body: HlsBody::Playlist(text),
            ..
        } => text,
        other => panic!("expected a playlist, got {other:?}"),
    }
}

fn parse(text: &str) -> MediaPlaylist {
    MediaPlaylist::parse(text, &test_harness::limits::hls()).expect("playlist parses")
}

fn fetch(origin: &HlsOrigin, name: &str) -> EgressResponse<HlsBody> {
    resolve(
        origin,
        HlsRequest::Resource {
            name: name.to_string(),
        },
    )
}

/// What a player needs from the playlist of `pattern` published from 1:
/// every segment present with its own duration, numbered from the first, a
/// gap exactly where nothing was delivered, and no part of a gap offered.
fn assert_time_and_numbering_kept(text: &str, pattern: &[bool], first_seq: u32) {
    let parsed = parse(text);
    let gaps: Vec<bool> = parsed.segments.iter().map(|s| s.gap).collect();
    let expected: Vec<bool> = pattern
        .iter()
        .copied()
        .skip(first_seq as usize - 1)
        .collect();
    assert_eq!(gaps, expected, "{text}");
    assert_eq!(parsed.msn.value(), u64::from(first_seq), "{text}");
    for s in &parsed.segments {
        assert_eq!(s.duration.get(), SEGMENT_SECS as f64, "{text}");
        assert!(!s.gap || s.parts.is_empty(), "a gap offers parts: {text}");
    }
    let uris: Vec<String> = parsed.segments.iter().map(|s| s.uri.clone()).collect();
    let mut sorted = uris.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), uris.len(), "uri repeated: {text}");
}

const CONTAINERS: [transmux::Container; 2] =
    [transmux::Container::Fmp4, transmux::Container::MpegTs];

const PATTERNS: [&[bool]; 5] = [
    &[false, true, false],
    &[false, true, true, false],
    &[true, false, false],
    &[false, false, true],
    &[true, true, false, true, true],
];

#[test]
fn classic_playlist_keeps_time_and_numbering_around_empty_segments() {
    for (pattern, container) in PATTERNS
        .into_iter()
        .flat_map(|p| CONTAINERS.map(|c| (p, c)))
    {
        let (_trunk, origin, writer) = setup(false, 8, container);
        publish_all(&writer, pattern);
        assert_time_and_numbering_kept(&playlist_text(&origin, None), pattern, 1);
    }
}

#[test]
fn low_latency_playlist_keeps_time_and_numbering_around_empty_segments() {
    for (pattern, container) in PATTERNS
        .into_iter()
        .flat_map(|p| CONTAINERS.map(|c| (p, c)))
    {
        let (_trunk, origin, writer) = setup(true, 8, container);
        publish_all(&writer, pattern);
        assert_time_and_numbering_kept(&playlist_text(&origin, None), pattern, 1);
    }
}

#[test]
fn parts_published_before_an_empty_segment_closed_are_not_offered() {
    let (_trunk, origin, writer) = setup(true, 8, transmux::Container::Fmp4);
    publish(&writer, 1, false);
    for idx in 0..2 {
        publish_part(&writer, 2, idx);
    }
    publish(&writer, 2, true);
    publish(&writer, 3, false);
    let text = playlist_text(&origin, None);
    assert_time_and_numbering_kept(&text, &[false, true, false], 1);
    assert!(!text.contains("part-2-"), "{text}");
}

#[test]
fn the_request_for_an_empty_segment_is_not_an_empty_body() {
    for container in CONTAINERS {
        let (_trunk, origin, writer) = setup(false, 8, container);
        publish_all(&writer, &[false, true, true, false]);
        let text = playlist_text(&origin, None);
        let parsed = parse(&text);
        for s in &parsed.segments {
            let response = fetch(&origin, &s.uri);
            if s.gap {
                assert_eq!(response, EgressResponse::NotFound, "{}", s.uri);
            } else {
                let EgressResponse::Ready {
                    body: HlsBody::Resource(bytes),
                    ..
                } = response
                else {
                    panic!("{} not served", s.uri);
                };
                assert!(!bytes.is_empty(), "{}", s.uri);
            }
        }
    }
}

#[test]
fn delta_update_over_empty_segments_keeps_the_sequence() {
    let pattern = [
        true, true, false, false, false, false, false, false, true, false,
    ];
    let (_trunk, origin, writer) = setup(true, 16, transmux::Container::Fmp4);
    publish_all(&writer, &pattern);
    let full = parse(&playlist_text(&origin, None));
    let delta_text = playlist_text(&origin, Some(SkipDirective::Yes));
    let delta = parse(&delta_text);
    let skipped = delta
        .skip
        .as_ref()
        .expect("skipped something")
        .skipped_segments;
    assert!(skipped >= 2, "{delta_text}");
    assert_eq!(delta.msn, full.msn, "{delta_text}");
    assert_eq!(
        delta.segments.len() + usize::try_from(skipped).unwrap(),
        full.segments.len(),
        "{delta_text}"
    );
    let kept = &full.segments[usize::try_from(skipped).unwrap()..];
    let uris = |segments: &[broadcast_hls::MediaSegment]| -> Vec<(String, bool)> {
        segments.iter().map(|s| (s.uri.clone(), s.gap)).collect()
    };
    assert_eq!(uris(&delta.segments), uris(kept), "{delta_text}");
    assert!(delta.segments.iter().any(|s| s.gap), "{delta_text}");
}
