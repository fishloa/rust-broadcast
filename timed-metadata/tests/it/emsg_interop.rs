//! Real SCTE-35-carrying emsg fixtures (incl. DASH-IF livesim2): extract the
//! splice and re-wrap it, asserting byte-identical round-trip.

use broadcast_core::timescale::Timescale;
use isobmff::emsg::{EmsgBox, PresentationTime};
use timed_metadata::convert::{
    EmsgConfig, SegmentTiming, emsg_to_scte35, emsg_to_v1, scte35_event_duration, scte35_to_emsg,
};

fn read_fixture(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("scte35/{name}"))
}

fn rewrap_matches(emsg_bytes: &[u8]) {
    let splice = emsg_to_scte35(emsg_bytes).expect("extract splice");
    // Rebuild cfg from the parsed box so the re-wrap is faithful.
    let b = EmsgBox::parse(emsg_bytes).unwrap();
    let cfg = EmsgConfig::new(
        b.timescale.expect("a non-zero timescale"),
        b.presentation_time,
        scte35_event_duration(emsg_bytes).expect("read duration"),
        b.value.to_string(),
        b.id,
    );
    let rebuilt = scte35_to_emsg(&splice, &cfg).expect("re-wrap");
    assert_eq!(
        rebuilt, emsg_bytes,
        "emsg round-trip must be byte-identical"
    );
}

#[test]
fn v0_scte35_emsg_is_retimed_to_v1_for_emission() {
    let raw = read_fixture("scte35-emsg-v0.bin");
    let v0 = EmsgBox::parse(&raw).unwrap();
    let PresentationTime::Delta(delta) = v0.presentation_time else {
        panic!("fixture must be version 0");
    };
    let timing = SegmentTiming {
        earliest_presentation_time: u64::from(delta),
        presentation_time_offset: 0,
        timescale: Timescale::try_new(90_000).expect("a non-zero timescale"),
    };
    let v1 = emsg_to_v1(&v0, &timing).expect("retime to v1");
    rewrap_matches(&v1.to_vec().expect("serialize v1"));
    assert_eq!(
        scte35_event_duration(&v1.to_vec().expect("serialize v1")).expect("duration"),
        None,
        "the fixture's unknown duration survives the retime"
    );
}

#[test]
fn v1_livesim_scte35_emsg_round_trips() {
    rewrap_matches(&read_fixture("emsg-v1-scte35-livesim.bin"));
}
