//! Validates `emsg_to_v1`/`emsg_to_v0` against the committed real broadcast
//! captures.
//!
//! SCTE 35 `emsg` boxes are version 1 (ANSI/SCTE 214-1:2024 §7.7.3,
//! `private/specs-verified/scte/dash/scte-214-1-2024.md`), so the v0
//! conversion runs on a same-length general scheme; the SCTE 35 scheme is
//! asserted to be refused.

use broadcast_core::timescale::Timescale;
use isobmff::emsg::{EmsgBox, EmsgVersion, PresentationTime};
use timed_metadata::Error;
use timed_metadata::convert::{SegmentTiming, emsg_to_v0, emsg_to_v1};

const GENERAL_SCHEME: &str = "urn:example:event:000:00";

fn timescale(value: u32) -> Timescale {
    Timescale::try_new(value).expect("a non-zero timescale")
}

fn read_fixture(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("scte35/{name}"))
}

fn general_scheme<'a>(boxx: &EmsgBox<'a>) -> EmsgBox<'a> {
    EmsgBox {
        scheme_id_uri: GENERAL_SCHEME,
        ..*boxx
    }
}

#[test]
fn v1_fixture_round_trips_through_v0_and_back_byte_identical() {
    let raw = read_fixture("emsg-v1-scte35-livesim.bin");
    let v1 = EmsgBox::parse(&raw).unwrap();

    // timescale 90_000, presentation_time Absolute(160_391_675_700_000),
    // event_duration 900_000, id 1_782_129_730
    assert_eq!(v1.timescale, Some(timescale(90_000)));
    assert_eq!(
        v1.presentation_time,
        PresentationTime::Absolute(160_391_675_700_000)
    );
    assert_eq!(v1.event_duration, 900_000);
    assert_eq!(v1.id, 1_782_129_730);
    assert_eq!(v1.scheme_id_uri, "urn:scte:scte35:2013:bin");
    assert_eq!(
        emsg_to_v0(&v1, &timing(160_391_675_700_000 - 90_000)),
        Err(Error::Scte35EmsgVersionZeroConversion)
    );

    let general = general_scheme(&v1);
    let expected = general.to_vec().unwrap();

    // v1 → v0: delta = T - EPT = 160_391_675_700_000 - (160_391_675_700_000 - 90_000) = 90_000
    let timing = timing(160_391_675_700_000 - 90_000);
    let v0 = emsg_to_v0(&general, &timing).unwrap();
    assert_eq!(v0.presentation_time, PresentationTime::Delta(90_000));
    assert_eq!(v0.version(), EmsgVersion::SegmentRelative);
    assert_eq!(v0.scheme_id_uri, GENERAL_SCHEME);
    assert_eq!(v0.value, v1.value);
    assert_eq!(v0.timescale, v1.timescale);
    assert_eq!(v0.event_duration, v1.event_duration);
    assert_eq!(v0.id, v1.id);
    assert_eq!(v0.message_data, v1.message_data);

    // v0 → v1: back to the original box
    let v1_back = emsg_to_v1(&v0, &timing).unwrap();
    assert_eq!(
        v1_back.presentation_time,
        PresentationTime::Absolute(160_391_675_700_000)
    );
    assert_eq!(
        v1_back.to_vec().unwrap(),
        expected,
        "v1→v0→v1 must match the fixture's field layout byte for byte"
    );
}

#[test]
fn v0_fixture_round_trips_through_v1_and_back_byte_identical() {
    let raw = read_fixture("scte35-emsg-v0.bin");
    let v0 = EmsgBox::parse(&raw).unwrap();
    assert_eq!(v0.timescale, Some(timescale(90_000)));
    assert_eq!(v0.presentation_time, PresentationTime::Delta(0));

    let general = general_scheme(&v0);
    let expected = general.to_vec().unwrap();
    let timing = timing(500_000);

    // v0 → v1: T = EPT + delta = 500_000 + 0 = 500_000
    let v1 = emsg_to_v1(&general, &timing).unwrap();
    assert_eq!(v1.presentation_time, PresentationTime::Absolute(500_000));
    // v1 → v0: back to Delta(0)
    let v0_back = emsg_to_v0(&v1, &timing).unwrap();
    assert_eq!(v0_back.presentation_time, PresentationTime::Delta(0));

    assert_eq!(
        v0_back.to_vec().unwrap(),
        expected,
        "v0→v1→v0 must match the fixture's field layout byte for byte"
    );
}

fn timing(ept: u64) -> SegmentTiming {
    SegmentTiming {
        earliest_presentation_time: ept,
        presentation_time_offset: 0,
        timescale: timescale(90_000),
    }
}

#[test]
fn timescale_mismatch_errors() {
    let raw = read_fixture("emsg-v1-scte35-livesim.bin");
    let v1 = EmsgBox::parse(&raw).unwrap();
    let timing = SegmentTiming {
        earliest_presentation_time: 0,
        presentation_time_offset: 0,
        timescale: timescale(48_000),
    };
    assert!(matches!(
        &(emsg_to_v1(&v1, &timing)),
        Err(timed_metadata::error::Error::EmsgTimescaleMismatch { .. })
    ));
    assert!(matches!(
        &(emsg_to_v0(&v1, &timing)),
        Err(timed_metadata::error::Error::EmsgTimescaleMismatch { .. })
    ));
}

#[test]
fn v0_with_past_start_errors() {
    let raw = read_fixture("scte35-emsg-v0.bin"); // Delta(0)
    let v0 = EmsgBox::parse(&raw).unwrap();

    // Convert v0→v1 first to get v1 with T = 500_000
    let v1 = emsg_to_v1(&v0, &timing(500_000)).unwrap();
    assert_eq!(v1.presentation_time, PresentationTime::Absolute(500_000));

    // Now try to convert v1→v0 with EPT > T (EPT = 1_000_000 > 500_000)
    let err = emsg_to_v0(&general_scheme(&v1), &timing(1_000_000)).unwrap_err();
    assert_eq!(err, Error::EmsgPresentationTimeBeforeEpt);
}

/// #4318 item 8: the box layer carries an emsg `timescale` of 0; this crate,
/// which needs a time scale, refuses it with its own typed error.
#[test]
fn a_zero_timescale_emsg_is_refused_here_not_in_the_box_layer() {
    let raw = read_fixture("emsg-v1-scte35-livesim.bin");
    let mut zeroed = raw.clone();
    let timescale_at = 12;
    zeroed[timescale_at..timescale_at + 4].fill(0);
    let parsed = EmsgBox::parse(&zeroed).expect("the box layer carries a zero timescale");
    assert_eq!(parsed.raw_timescale(), 0);
    let timing = timing(0);
    assert!(matches!(
        emsg_to_v0(&parsed, &timing),
        Err(Error::EmsgZeroTimescale)
    ));
    assert!(matches!(
        emsg_to_v1(&parsed, &timing),
        Err(Error::EmsgZeroTimescale)
    ));
}
