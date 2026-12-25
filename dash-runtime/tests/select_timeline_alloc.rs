//! #5179: checking a `SegmentTimeline` that many Representations inherit does
//! not copy it per Representation.
//!
//! The counter is process-wide, so this binary carries exactly one `#[test]`.

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_net::abr::Policy;
use dash_runtime::selection::select;

#[global_allocator]
static A: test_alloc::ProcessCounting = test_alloc::ProcessCounting::new();

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const SEGMENTS: usize = 20_000;
const SMALL_SET: usize = 10;
const LARGE_SET: usize = 1000;

fn mpd(segments: usize, reps: usize) -> Mpd {
    let mut body = String::from(
        "<SegmentTemplate timescale=\"1000\" media=\"$RepresentationID$-$Time$.m4s\" initialization=\"$RepresentationID$-i.mp4\"><SegmentTimeline>",
    );
    for i in 0..segments {
        body.push_str(&format!("<S d=\"{}\"/>", 2000 + i % 7));
    }
    body.push_str("</SegmentTimeline></SegmentTemplate>");
    for i in 0..reps {
        body.push_str(&format!(
            "<Representation id=\"r{i}\" bandwidth=\"{}\" codecs=\"avc1.64001f\"/>",
            100_000 + i
        ));
    }
    let xml = format!(
        "<MPD xmlns=\"{NS}\" type=\"static\" mediaPresentationDuration=\"PT1H\" minBufferTime=\"PT2S\"><Period id=\"1\"><AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">{body}</AdaptationSet></Period></MPD>"
    );
    Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).expect("parse")
}

#[test]
fn a_shared_timeline_is_not_copied_for_each_representation() {
    for reps in [SMALL_SET, LARGE_SET] {
        let doc = mpd(SEGMENTS, reps);
        let timeline_bytes = doc.periods[0].adaptation_sets[0]
            .segment
            .template
            .as_ref()
            .and_then(|t| t.multi.timeline.as_ref())
            .map_or(0, |t| t.entries.len() * size_of_val(&t.entries[0]));
        assert!(timeline_bytes > 100_000, "{timeline_bytes}");
        A.reset_largest();
        let (allocs, sel) = A.allocs_during(|| select(&doc, 0, &Policy::default(), None));
        assert_eq!(sel.variants.len(), reps);
        assert!(
            A.largest() < timeline_bytes / 4,
            "{reps} representations: the largest allocation was {} bytes over {allocs} allocations, the timeline is {timeline_bytes}",
            A.largest()
        );
    }
}
