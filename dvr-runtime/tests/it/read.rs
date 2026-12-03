//! Read planning and the torn-line rule (DESIGN §3.6, §3.7).

use std::time::Duration;

use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use broadcast_hls::{CustomTagName, MediaPlaylist, ParseOptions};
use dvr_runtime::read::{
    ArchiveScan, InitRef, LiveSegment, PlaylistError, UnsupportedTag, checked_range, merge,
    parse_period_playlist, window,
};
use dvr_runtime::{ArchiveContainer, PeriodNum};
use media_plane::ids::SegmentSeq;

use crate::support::{present_event, segment_at};
use dvb_si::epg::PresentEventTracker;

fn archived(
    seq: u32,
    start_ns: u64,
    secs: u64,
    discontinuous: bool,
    period: u32,
) -> dvr_runtime::read::ArchivedSegment {
    dvr_runtime::read::ArchivedSegment::new(
        SegmentSeq::new(seq),
        Instant::from_nanos(start_ns),
        Duration::from_secs(secs),
        PeriodNum::new(period),
        ByteRange::new(u64::from(seq) * 10, 10),
    )
    .with_discontinuous(discontinuous)
    .with_init(Some(ByteRange::new(0, 4)))
}

fn catchup(seq: u32, secs: u64, discontinuous: bool) -> dvr_runtime::read::CatchupSegment<u8> {
    dvr_runtime::read::CatchupSegment::new(SegmentSeq::new(seq), Duration::from_secs(secs))
        .with_discontinuous(discontinuous)
}

fn live(seq: u32, secs: u64, discontinuous: bool) -> LiveSegment<u8> {
    LiveSegment::new(SegmentSeq::new(seq), Duration::from_secs(secs), 1)
        .with_discontinuous(discontinuous)
}

#[test]
fn merge_excludes_archived_segments_from_the_live_tail() {
    let archived = [
        archived(1, 0, 2, false, 0),
        archived(2, 2_000_000_000, 2, false, 0),
        archived(3, 4_000_000_000, 2, false, 0),
    ];
    let live = [
        live(1, 2, false),
        live(2, 2, false),
        live(3, 2, false),
        live(4, 2, false),
    ];
    let combined = merge(&archived, &live);
    let seqs: Vec<u32> = combined.iter().map(|s| s.seq.value()).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4]);
    assert_eq!(
        combined[0].init,
        Some(InitRef::Archived {
            period: PeriodNum::new(0),
            span: ByteRange::new(0, 4)
        })
    );
    assert_eq!(combined[3].init, Some(InitRef::Live(1)));
}

#[test]
fn merge_marks_a_gap_between_archive_and_live_tail() {
    let archived = [archived(2, 2_000_000_000, 2, false, 0)];
    let gapped = merge(&archived, &[live(7, 2, false), live(8, 2, false)]);
    assert!(gapped[1].discontinuous, "the tail skips 3..=6");
    assert!(!gapped[2].discontinuous);
    let contiguous = merge(&archived, &[live(3, 2, false)]);
    assert!(!contiguous[1].discontinuous);
}

#[test]
fn merge_marks_a_sequence_jump_inside_the_archive() {
    let archived = [
        archived(0, 0, 2, false, 0),
        archived(7, 2_000_000_000, 2, false, 1),
        archived(8, 4_000_000_000, 2, false, 1),
    ];
    let combined = merge::<u8>(&archived, &[]);
    assert!(!combined[0].discontinuous);
    assert!(combined[1].discontinuous, "archived 0 -> 7 skips 1..=6");
    assert!(!combined[2].discontinuous);
}

#[test]
fn merge_empty_archive_uses_every_live_segment() {
    let combined = merge(&[], &[live(5, 1, false), live(6, 1, true)]);
    let seqs: Vec<u32> = combined.iter().map(|s| s.seq.value()).collect();
    assert_eq!(seqs, vec![5, 6]);
    assert!(combined[1].discontinuous);
}

#[test]
fn window_keeps_only_the_trailing_seconds() {
    let combined = [
        catchup(1, 10, false),
        catchup(2, 10, false),
        catchup(3, 10, false),
    ];
    let windowed = window(&combined, Some(Duration::from_secs(5)));
    let seqs: Vec<u32> = windowed.segments.iter().map(|s| s.seq.value()).collect();
    assert_eq!(seqs, vec![3]);
}

#[test]
fn window_is_correct_across_a_reconnect_whose_pts_restarted() {
    let segment = |seq: u32, discontinuous: bool| catchup(seq, 4, discontinuous);
    let combined = [
        segment(1, false),
        segment(2, false),
        segment(3, false),
        segment(4, false),
        segment(5, false),
        segment(7, true),
        segment(8, false),
        segment(9, false),
    ];
    let seqs = |w| -> Vec<u32> {
        window(&combined, Some(Duration::from_secs(w)))
            .segments
            .iter()
            .map(|s| s.seq.value())
            .collect()
    };
    assert_eq!(seqs(8), vec![7, 8, 9]);
    assert_eq!(seqs(12), vec![5, 7, 8, 9]);
    assert_eq!(seqs(4), vec![8, 9]);
    assert_eq!(seqs(1), vec![9]);
    assert_eq!(seqs(10_000), vec![1, 2, 3, 4, 5, 7, 8, 9]);
    assert!(
        window::<u8>(&[], Some(Duration::from_secs(5)))
            .segments
            .is_empty()
    );
}

#[test]
fn window_none_or_zero_returns_everything() {
    let combined = [catchup(1, 2, false)];
    assert_eq!(window(&combined, None).segments.len(), 1);
    assert_eq!(window(&combined, Some(Duration::ZERO)).segments.len(), 1);
}

#[test]
fn a_playlist_without_the_archive_marker_is_not_an_archive() {
    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:2,\np0.m4s\n";
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(0),
            ArchiveContainer::Fmp4,
            text.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::NotAnArchive)
    ));
}

#[test]
fn a_marker_for_another_period_or_container_is_rejected() {
    let golden = test_fixtures::read_to_string("golden/dvr-runtime/p4.m3u8");
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(5),
            ArchiveContainer::Fmp4,
            golden.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::PeriodMismatch {
            tag: 4,
            file: 5,
            ..
        })
    ));
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Ts,
            golden.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::ContainerMismatch)
    ));
    let other_version = golden.replace("VERSION=2", "VERSION=3");
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Fmp4,
            other_version.as_bytes(),
            &test_harness::limits::hls(),
        ),
        Err(PlaylistError::UnsupportedVersion { found: 3, .. })
    ));
}

#[test]
fn a_sequence_mismatch_and_a_foreign_uri_are_typed() {
    let golden = test_fixtures::read_to_string("golden/dvr-runtime/p4.m3u8");
    let bad_seq = golden.replace("SEQ=121", "SEQ=999");
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Fmp4,
            bad_seq.as_bytes(),
            &test_harness::limits::hls(),
        ),
        Err(PlaylistError::SequenceMismatch { index: 1, .. })
    ));
    let foreign = golden.replace("p4.m4s\n", "p9.m4s\n");
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Fmp4,
            foreign.as_bytes(),
            &test_harness::limits::hls(),
        ),
        Err(PlaylistError::ForeignUri { index: 0, .. })
    ));
    let doubled = golden.replace(
        "#EXT-X-RUSTBROADCAST-TIMING:SEQ=121",
        "#EXT-X-RUSTBROADCAST-TIMING:SEQ=121,DTS=1,DUR=1,TIMESCALE=1\n#EXT-X-RUSTBROADCAST-TIMING:SEQ=121",
    );
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Fmp4,
            doubled.as_bytes(),
            &test_harness::limits::hls(),
        ),
        Err(PlaylistError::DuplicateTiming { index: 1, .. })
    ));
    let malformed = golden.replace(
        "DUR=2000000000,TIMESCALE=1000000000\n#EXT-X-DISCONTINUITY",
        "DUR=2000000000,TIMESCALE=0\n#EXT-X-DISCONTINUITY",
    );
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Fmp4,
            malformed.as_bytes(),
            &test_harness::limits::hls(),
        ),
        Err(PlaylistError::MalformedTiming { index: 0 | 1, .. })
    ));
    let gap = golden.replace(
        "#EXT-X-RUSTBROADCAST-TIMING:SEQ=121",
        "#EXT-X-GAP\n#EXT-X-RUSTBROADCAST-TIMING:SEQ=121",
    );
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Fmp4,
            gap.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::Unsupported {
            index: 1,
            tag: UnsupportedTag::Gap,
            ..
        })
    ));
}

#[test]
fn a_key_is_reported_at_the_first_keyed_segment() {
    let text = ts_playlist(&format!(
        "{}{}#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n{}",
        ts_record(0, 0),
        ts_record(1, 100),
        ts_record(2, 200)
    ));
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(0),
            ArchiveContainer::Ts,
            text.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::Unsupported {
            index: 2,
            tag: UnsupportedTag::Key,
            ..
        })
    ));
}

#[test]
fn unsupported_tags_are_labelled_by_their_spec_token() {
    assert_eq!(UnsupportedTag::Gap.name(), "EXT-X-GAP");
    assert_eq!(UnsupportedTag::Key.name(), "EXT-X-KEY");
    assert_eq!(UnsupportedTag::Parts.name(), "EXT-X-PART");
    assert_eq!(UnsupportedTag::Gap.to_string(), "EXT-X-GAP");
}

#[test]
fn torn_tail_every_byte_keeps_exactly_the_complete_records() {
    let golden = test_fixtures::read_to_string("golden/dvr-runtime/p4.m3u8");
    let header_end = golden.find("#EXT-X-DATERANGE:").expect("first record");
    let uris: Vec<usize> = golden
        .match_indices("p4.m4s\n")
        .map(|(at, _)| at + "p4.m4s\n".len())
        .collect();
    for cut in header_end..=golden.len() {
        let mut bytes = golden.as_bytes()[..cut].to_vec();
        bytes.extend_from_slice(&[0, 0, 0]);
        let parsed = parse_period_playlist(
            PeriodNum::new(4),
            ArchiveContainer::Fmp4,
            &bytes,
            &test_harness::limits::hls(),
        )
        .unwrap_or_else(|e| panic!("cut at {cut}: {e}"));
        let complete = uris.iter().filter(|end| **end <= cut).count();
        assert_eq!(
            parsed.segments.len(),
            complete,
            "cut at {cut}: expected {complete} complete records"
        );
        assert!(parsed.torn_bytes >= 3, "cut at {cut}: the NUL tail is torn");
        assert!(parsed.torn_records <= 1);
        for (index, segment) in parsed.segments.iter().enumerate() {
            assert_eq!(segment.seq, SegmentSeq::new(120 + index as u32));
        }
    }
}

#[test]
fn checked_range_rejects_a_span_the_file_cannot_back() {
    let good = ByteRange::new(0, 10);
    assert_eq!(checked_range(good, 10).expect("exact"), good);
    assert!(matches!(
        checked_range(ByteRange::new(1, 10), 10),
        Err(dvr_runtime::read::ReadError::RangeBeyondFile { file_len: 10, .. })
    ));
    assert!(matches!(
        checked_range(ByteRange::new(4, 0), 10),
        Err(dvr_runtime::read::ReadError::EmptyRange { .. })
    ));
    let overflow = ByteRange::new(u64::MAX, 2);
    assert!(matches!(
        checked_range(overflow, u64::MAX),
        Err(dvr_runtime::read::ReadError::RangeBeyondFile { .. })
    ));
}

#[test]
fn a_period_playlist_exposes_its_programmes_and_wall_times() {
    let golden = test_fixtures::read_to_string("golden/dvr-runtime/p4.m3u8");
    let parsed = parse_period_playlist(
        PeriodNum::new(4),
        ArchiveContainer::Fmp4,
        golden.as_bytes(),
        &test_harness::limits::hls(),
    )
    .expect("parses");
    assert_eq!(
        parsed.segments[0].wall,
        Some(jiff::Timestamp::from_millisecond(1_716_055_202_000).expect("ts"))
    );
    assert_eq!(
        parsed.programmes[0].scheduled_start,
        Some(jiff::Timestamp::from_millisecond(1_716_055_200_000).expect("ts"))
    );
    let mut tracker = PresentEventTracker::new(
        1537,
        std::num::NonZeroUsize::MAX,
        std::num::NonZeroUsize::MAX,
        crate::support::programme(1537).resync,
    );
    let change = present_event(
        &mut tracker,
        1537,
        30807,
        "Die \"Drei\" Frage",
        crate::support::ts_at(0),
        Duration::from_secs(3600),
    );
    let _ = change;
    let _ = ArchiveScan::default();
    let _ = segment_at(0, 1, 0, false);
}

fn ts_playlist(records: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-RUSTBROADCAST-ARCHIVE:VERSION=1,CONTAINER=TS,PERIOD=0\n{records}"
    )
}

fn ts_record(seq: u32, offset: u64) -> String {
    format!(
        "#EXT-X-RUSTBROADCAST-TIMING:SEQ={seq},DTS={},DUR=2000000000,TIMESCALE=1000000000\n#EXTINF:2,\n#EXT-X-BYTERANGE:100@{offset}\np0.ts\n",
        u64::from(seq) * 2_000_000_000
    )
}

#[test]
fn a_record_after_endlist_is_rejected() {
    let text = ts_playlist(&format!(
        "{}#EXT-X-ENDLIST\n{}",
        ts_record(0, 0),
        ts_record(1, 100)
    ));
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(0),
            ArchiveContainer::Ts,
            text.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::RecordAfterEndlist)
    ));
}

#[test]
fn two_endlists_are_rejected() {
    let text = ts_playlist(&format!(
        "{}#EXT-X-ENDLIST\n#EXT-X-ENDLIST\n",
        ts_record(0, 0)
    ));
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(0),
            ArchiveContainer::Ts,
            text.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::DuplicateEndlist)
    ));
}

#[test]
fn a_key_is_rejected_through_the_typed_decoder() {
    let text = ts_playlist(&format!(
        "#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n{}",
        ts_record(0, 0)
    ));
    assert!(matches!(
        parse_period_playlist(
            PeriodNum::new(0),
            ArchiveContainer::Ts,
            text.as_bytes(),
            &test_harness::limits::hls()
        ),
        Err(PlaylistError::Unsupported {
            index: 0,
            tag: UnsupportedTag::Key,
            ..
        })
    ));
}

/// The `dvr_playlist` fuzz target's steps on one input: parse it through
/// `broadcast-hls`, render the parsed playlist, and require the rendering to
/// re-parse to the same playlist — the same segments (whose tags compare as a
/// set, since a typed tag can move next to its segment) and the same tags,
/// written once (issue #4214).
fn assert_reparses(bytes: &[u8]) -> (MediaPlaylist, String) {
    let data = bytes.get(1..).expect("the playlist bytes");
    let mut end = data.len();
    while end > 0 && data[end - 1] == 0 {
        end -= 1;
    }
    let complete = match data[..end].iter().rposition(|&b| b == b'\n') {
        Some(last) => &data[..last + 1],
        None => &[],
    };
    let text = std::str::from_utf8(complete).expect("complete lines are UTF-8");
    let options = ParseOptions::default().with_segment_scoped_tag(
        CustomTagName::new("EXT-X-RUSTBROADCAST-TIMING").expect("a tag name"),
    );
    let parsed = MediaPlaylist::parse_with_options(text, &test_harness::limits::hls(), &options)
        .expect("the text parses through broadcast-hls");
    let rendered = parsed.to_m3u8().expect("the parsed playlist renders");
    let again =
        MediaPlaylist::parse_with_options(&rendered, &test_harness::limits::hls(), &options)
            .unwrap_or_else(|e| panic!("a rendered playlist parses back: {e}\n{rendered}"));
    let tags_of = |playlist: &MediaPlaylist| -> Vec<Vec<String>> {
        let mut tags: Vec<Vec<String>> = playlist
            .segments
            .iter()
            .map(|segment| {
                let mut lines = segment.pre_tags.clone();
                lines.sort();
                lines
            })
            .collect();
        tags.sort();
        tags
    };
    assert_eq!(tags_of(&again), tags_of(&parsed), "{rendered}");
    assert_eq!(again.extra_tags, parsed.extra_tags, "{rendered}");
    assert_eq!(again.iframes_only, parsed.iframes_only, "{rendered}");
    (again, rendered)
}

/// A period whose tags each render from a typed field reads back from its own
/// rendering, and every one of those tags is written once (issue #4214).
#[test]
fn a_playlist_with_typed_tags_renders_into_one_it_reads_back() {
    let text = test_fixtures::read_to_string("hls/handbuilt/dvr-runtime-typed-tags.m3u8");
    let mut bytes = vec![4 << 1];
    bytes.extend_from_slice(text.as_bytes());
    let (again, rendered) = assert_reparses(&bytes);
    assert_eq!(again.segments.len(), 2);
    for line in [
        "#EXT-X-I-FRAMES-ONLY",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://example.com/a.key\"",
        "#EXT-X-PROGRAM-DATE-TIME:2024-05-18T18:00:02.000Z",
        "#EXT-X-RUSTBROADCAST-TIMING:SEQ=120,DTS=240000000000,DUR=2000000000,TIMESCALE=1000000000",
    ] {
        assert_eq!(
            rendered.matches(line).count(),
            1,
            "{line} is written once:\n{rendered}"
        );
    }
}

fn untimed_middle() -> String {
    let golden = test_fixtures::read_to_string("golden/dvr-runtime/p4.m3u8");
    let untimed = golden.replace(
        "#EXT-X-RUSTBROADCAST-TIMING:SEQ=121,DTS=242000000000,DUR=2000000000,TIMESCALE=1000000000\n",
        "",
    );
    let third = "#EXT-X-RUSTBROADCAST-TIMING:SEQ=122,DTS=250000000000,DUR=2000000000,TIMESCALE=1000000000\n#EXTINF:2,\n#EXT-X-BYTERANGE:100@200000\np4.m4s\n#EXT-X-ENDLIST";
    untimed.replace("#EXT-X-ENDLIST", third)
}

/// A segment with no timing tag is read, not refused: its duration is its
/// `EXTINF`, its start follows the previous segment's end, and the playlist
/// reports it. The timed segments around it keep their recorded timing.
#[test]
fn an_untimed_segment_between_timed_ones_is_read_and_reported() {
    let text = untimed_middle();
    let parsed = parse_period_playlist(
        PeriodNum::new(4),
        ArchiveContainer::Fmp4,
        text.as_bytes(),
        &test_harness::limits::hls(),
    )
    .expect("an untimed segment is readable");
    assert_eq!(parsed.untimed_segments, 1);
    let [first, middle, last] = parsed.segments.as_slice() else {
        panic!("three segments, got {:?}", parsed.segments);
    };
    assert!(first.timed && !middle.timed && last.timed);
    assert_eq!(first.start, Instant::from_nanos(240_000_000_000));
    assert_eq!(middle.start, Instant::from_nanos(242_000_000_000));
    assert_eq!(middle.duration, Duration::from_secs(2));
    assert_eq!(last.start, Instant::from_nanos(250_000_000_000));
    assert_eq!(
        middle.seq,
        SegmentSeq::new(121),
        "the position still numbers it"
    );
}

/// Catch-up planning lists the untimed segment in sequence like any other:
/// the merge and the window use sequence numbers and durations, which an
/// untimed segment has.
#[test]
fn catch_up_plans_over_an_untimed_segment() {
    let text = untimed_middle();
    let parsed = parse_period_playlist(
        PeriodNum::new(4),
        ArchiveContainer::Fmp4,
        text.as_bytes(),
        &test_harness::limits::hls(),
    )
    .expect("readable");
    let planned = merge::<u8>(&parsed.segments, &[]);
    let seqs: Vec<u32> = planned.iter().map(|s| s.seq.value()).collect();
    assert_eq!(seqs, [120, 121, 122]);
    assert_eq!(planned[1].duration, Duration::from_secs(2));
    assert!(!planned[2].discontinuous, "a gap-free chain");
    let windowed = window(&planned, Some(Duration::from_secs(3)));
    assert_eq!(windowed.segments.len(), 2);
}

/// Found by the `dvr_playlist` fuzz target: two `EXT-X-SERVER-CONTROL` lines
/// naming the same unmodelled attribute were read into one list twice, so the
/// playlist rendered from them did not parse back.
#[test]
fn a_playlist_with_a_repeated_server_control_attribute_renders_and_parses_back() {
    let text = b"#EXTM3U\n#\n#EXT-X-TARGETDURATION:3\n\
#EXT-X-RUSTBROADCAST-ARCHIVE:VERSION=1,CONTAINER=TS,PERIOD=4\n\n\
#EXT-X-SERVER-CONTROL:C1\0\0\0\0TS=0,\n\
#EXT-X-SERVER-CONTROL:C1\0\0\0\0TS=\n";
    let limits = test_harness::limits::hls();
    let period = PeriodNum::new(4);
    let playlist = parse_period_playlist(period, ArchiveContainer::Ts, text, &limits)
        .expect("the archive playlist parses");
    let name = CustomTagName::new("EXT-X-RUSTBROADCAST-TIMING").expect("tag name");
    let options = ParseOptions::default().with_segment_scoped_tag(name);
    let complete = &text[..text.len() - 1];
    let complete = std::str::from_utf8(complete).expect("text");
    let parsed = MediaPlaylist::parse_with_options(&format!("{complete}\n"), &limits, &options)
        .expect("parses");
    let rendered = parsed.to_m3u8().expect("renders");
    let again = parse_period_playlist(period, ArchiveContainer::Ts, rendered.as_bytes(), &limits)
        .expect("a rendered archive playlist parses back");
    assert_eq!(again.segments, playlist.segments);
    assert_eq!(again.closed, playlist.closed);
}
