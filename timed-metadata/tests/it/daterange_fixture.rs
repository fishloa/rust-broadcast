//! Real `EXT-X-DATERANGE` lines from a production packager (Unified Streaming).
//! The SCTE35-OUT hex is the splice input; PLANNED-DURATION is the golden output.

use broadcast_core::traits::Parse;
use broadcast_hls::{DateRange, DecimalSeconds, Scte35Kind};
use scte35_splice::SpliceInfoSection;
use timed_metadata::TimeAnchor;
use timed_metadata::convert::scte35_to_daterange;
use timed_metadata::event::TimedEvent;

fn read_fixture(name: &str) -> String {
    test_fixtures::read_to_string(&format!("hls/daterange/{name}"))
}

fn check(line: &str, expect_id: &str) {
    let dr = DateRange::parse_tag_line(line.trim()).expect("parse fixture line");
    assert_eq!(dr.id(), expect_id);
    assert_eq!(
        dr.planned_duration(),
        Some(DecimalSeconds::new(24.0).unwrap())
    );
    let (cue, raw) = dr.scte35().expect("scte35 attr");
    assert_eq!(cue, Scte35Kind::Out);

    let section = SpliceInfoSection::parse(&raw).expect("hex decodes to splice");
    let ev = TimedEvent::from_scte35(&section, &raw).unwrap();
    assert_eq!(ev.duration.unwrap().ticks_90khz(), 2_160_000);

    let anchor = TimeAnchor {
        pts_90k: 0,
        utc_epoch_ms: 0,
    };
    let regen = scte35_to_daterange(&ev, &anchor).unwrap();
    assert_eq!(
        regen.planned_duration(),
        Some(DecimalSeconds::new(24.0).unwrap())
    );
    assert_eq!(regen.scte35().unwrap().1, raw);

    let again = DateRange::parse_tag_line(&regen.to_tag_line().unwrap()).unwrap();
    assert_eq!(again, regen);
}

#[test]
fn unified_daterange_2002() {
    check(&read_fixture("daterange_2002.txt"), "2002");
}

#[test]
fn unified_daterange_2004() {
    check(&read_fixture("daterange_2004.txt"), "2004");
}
