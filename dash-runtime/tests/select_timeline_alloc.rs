//! #5179: checking Segment information that many Representations inherit (a
//! `SegmentTimeline`, a `SegmentURL` list, a long template) does not copy it
//! for each Representation: what `select` allocates for 1000 Representations
//! is what it allocates for 10 plus a small amount for each further one.
//!
//! The counter is process-wide, so this binary carries exactly one `#[test]`.

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_net::abr::Policy;
use dash_runtime::selection::select;

#[global_allocator]
static A: test_alloc::ProcessProfile = test_alloc::ProcessProfile::new();

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const SHARED_ENTRIES: usize = 20_000;
const LONG_ATTRIBUTE: usize = 1 << 20;
const SMALL_SET: usize = 10;
const LARGE_SET: usize = 1000;
const PER_REPRESENTATION_BUDGET: usize = 4096;
const TEMPLATE: &str =
    "media=\"$RepresentationID$/$Number$.m4s\" initialization=\"$RepresentationID$/i.mp4\"";

fn shared_timeline() -> String {
    let mut body = format!("<SegmentTemplate timescale=\"1000\" {TEMPLATE}><SegmentTimeline>");
    for i in 0..SHARED_ENTRIES {
        body.push_str(&format!("<S d=\"{}\"/>", 2000 + i % 7));
    }
    body.push_str("</SegmentTimeline></SegmentTemplate>");
    body
}

fn shared_list() -> String {
    let mut body = String::from("<SegmentList timescale=\"1000\" duration=\"2000\">");
    for i in 0..SHARED_ENTRIES {
        body.push_str(&format!("<SegmentURL media=\"s{i}.m4s\"/>"));
    }
    body.push_str("</SegmentList>");
    body
}

fn shared_template() -> String {
    let pad = "x".repeat(LONG_ATTRIBUTE);
    format!(
        "<SegmentTemplate timescale=\"1000\" duration=\"2000\" media=\"$RepresentationID$/$Number$/{pad}.m4s\" initialization=\"$RepresentationID$/{pad}.mp4\"/>"
    )
}

fn mpd(shared: &str, reps: usize) -> Mpd {
    let mut body = String::from(shared);
    for i in 0..reps {
        body.push_str(&format!(
            "<Representation id=\"r{i}\" bandwidth=\"{}\" codecs=\"avc1.64001f\"/>",
            100_000 + i
        ));
    }
    let xml = format!(
        "<MPD xmlns=\"{NS}\" type=\"static\" mediaPresentationDuration=\"PT1H\" minBufferTime=\"PT2S\"><Period id=\"1\"><AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">{body}</AdaptationSet></Period></MPD>"
    );
    let limits = test_harness::limits::dash()
        .with_max_bytes(8 << 20)
        .with_max_attribute_bytes(2 * LONG_ATTRIBUTE);
    Mpd::parse_with(xml.as_bytes(), &limits).expect("parse")
}

fn selected_bytes(shared: &str, reps: usize) -> usize {
    let doc = mpd(shared, reps);
    let (sample, sel) = A.measure(|| select(&doc, 0, &Policy::default(), None));
    assert_eq!(sel.variants.len(), reps);
    sample.bytes
}

#[test]
fn shared_segment_information_is_not_copied_for_each_representation() {
    for (what, shared) in [
        ("timeline", shared_timeline()),
        ("segment list", shared_list()),
        ("long template", shared_template()),
    ] {
        let small = selected_bytes(&shared, SMALL_SET);
        let large = selected_bytes(&shared, LARGE_SET);
        let budget = small + (LARGE_SET - SMALL_SET) * PER_REPRESENTATION_BUDGET;
        assert!(
            large <= budget,
            "{what}: {LARGE_SET} representations allocated {large} bytes, {SMALL_SET} allocated {small}, budget {budget}"
        );
    }
}
