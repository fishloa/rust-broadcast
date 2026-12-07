//! Parse a real DASH MPD — the committed `fixtures/dash/manifest.mpd` — into the
//! typed model and print its Periods, AdaptationSets and Representations.
//!
//! Run with `cargo run -p broadcast-dash --example parse_mpd`.

use std::path::PathBuf;

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::limits::Limits;

const MPD_BYTES: u64 = 4 << 20;

/// A whole MPD, read within the byte ceiling the parser is given below.
const MPD_LIMIT: Limit = Limit::new("MPD", MPD_BYTES);

fn segment_kind(seg: &broadcast_dash::SegmentLayer) -> &'static str {
    if seg.template.is_some() {
        "SegmentTemplate"
    } else if seg.list.is_some() {
        "SegmentList"
    } else if seg.base.is_some() {
        "SegmentBase"
    } else {
        "none"
    }
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| test_fixtures::path("dash/manifest.mpd"));
    let xml = read_file_bounded_string(&path, MPD_LIMIT).expect("read the committed MPD fixture");

    let limits = Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(MPD_BYTES as usize)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000);
    let mpd = Mpd::parse_with(xml.as_bytes(), &limits).expect("valid MPD");
    println!(
        "MPD id={:?} type={:?} periods={}",
        mpd.id,
        mpd.kind,
        mpd.periods.len()
    );
    for (pi, period) in mpd.periods.iter().enumerate() {
        println!("Period {} (id={:?})", pi, period.id);
        for (ai, set) in period.adaptation_sets.iter().enumerate() {
            println!(
                "  AdaptationSet {} (id={:?}, content_type={:?}, lang={:?})",
                ai, set.id, set.content_type, set.lang
            );
            for rep in &set.representations {
                println!(
                    "    Representation id={} bandwidth={} codecs={:?} segments={}",
                    rep.id,
                    rep.bandwidth,
                    rep.common.codecs,
                    segment_kind(&rep.segment)
                );
            }
        }
    }

    let rendered = mpd.to_xml().expect("render");
    assert_eq!(
        Mpd::parse_with(rendered.as_bytes(), &limits).expect("re-parse"),
        mpd
    );
}
