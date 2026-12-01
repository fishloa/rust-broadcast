//! The ISO/IEC 23001-17 draft boxes no file carries (`clev`, `splz`, `snuc`,
//! `disi`, `ilcp`), the `ilce` sample group and the `scvg`/`stvg` track groups.
//! No encoder this suite can run writes them, so each is built from the draft's
//! syntax, written, read back through the item-property and sample-group
//! paths and written again byte for byte.

use broadcast_core::{Parse, Serialize};
use isobmff::image::ItemProperty;
use isobmff::registered::{SampleGroupType, TrackGroupType};
use isobmff::sample_groups::SgpdEntry;
use isobmff::uncv::{
    ComponentReferenceLevel, ComponentReferenceLevelBox, DisparityInformationBox,
    FieldInterlaceDescription, FieldInterlaceProperty, InterlaceType, PolarizationAngle,
    PolarizationPatternBox, SensorNonUniformityCorrectionBox, UncvProperty,
};

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn through_property(raw: &[u8]) -> UncvProperty {
    match ItemProperty::parse_box(raw).expect("property") {
        ItemProperty::Uncompressed(p) => {
            assert_eq!(bytes_of(&p), raw);
            p
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn clev_levels_round_trip_with_reserved_bits() {
    let mut level = ComponentReferenceLevel::new(3, true, -16, 240);
    level.reserved = 0x2A;
    let boxed = ComponentReferenceLevelBox::new(vec![
        level.clone(),
        ComponentReferenceLevel::new(4, false, 0, 1023),
    ]);
    let raw = bytes_of(&boxed);
    let parsed = ComponentReferenceLevelBox::parse(&raw).expect("clev");
    assert_eq!(parsed, boxed);
    assert_eq!(parsed.levels()[0], level);
    assert_eq!(bytes_of(&parsed), raw);
    assert!(matches!(
        through_property(&raw),
        UncvProperty::ReferenceLevel(_)
    ));
}

#[test]
fn splz_keeps_the_no_filter_marker_and_angles() {
    let angles = [
        PolarizationAngle::Degrees(90.0),
        PolarizationAngle::Degrees(45.0),
        PolarizationAngle::Degrees(135.0),
        PolarizationAngle::NoFilter,
    ];
    let boxed = PolarizationPatternBox::new(vec![0, 2], 2, 2, &angles).expect("splz");
    let raw = bytes_of(&boxed);
    let parsed = PolarizationPatternBox::parse(&raw).expect("splz");
    assert_eq!(parsed.angles().collect::<Vec<_>>(), angles);
    assert_eq!(parsed.component_indices(), &[0, 2]);
    assert_eq!(bytes_of(&parsed), raw);
    assert!(PolarizationPatternBox::new(vec![], 2, 2, &angles[..3]).is_err());
    assert!(matches!(
        through_property(&raw),
        UncvProperty::PolarizationPattern(_)
    ));
}

#[test]
fn snuc_tables_round_trip() {
    let boxed = SensorNonUniformityCorrectionBox::new(
        vec![],
        true,
        2,
        2,
        &[1.0, 1.5, 2.0, 2.5],
        &[0.0, -1.0, 0.25, 4.0],
    )
    .expect("snuc");
    let raw = bytes_of(&boxed);
    let parsed = SensorNonUniformityCorrectionBox::parse(&raw).expect("snuc");
    assert!(parsed.nuc_is_applied());
    assert_eq!(parsed.gains().collect::<Vec<_>>(), [1.0, 1.5, 2.0, 2.5]);
    assert_eq!(parsed.offsets().collect::<Vec<_>>(), [0.0, -1.0, 0.25, 4.0]);
    assert_eq!(bytes_of(&parsed), raw);
    assert!(matches!(
        through_property(&raw),
        UncvProperty::NonUniformityCorrection(_)
    ));
}

#[test]
fn snuc_refuses_a_table_larger_than_the_box() {
    let mut raw = bytes_of(
        &SensorNonUniformityCorrectionBox::new(vec![], false, 1, 1, &[1.0], &[1.0]).expect("snuc"),
    );
    let width_at = raw.len() - 4 * 2 - 8 - 1 + 1;
    raw[width_at..width_at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    raw[width_at + 4..width_at + 8].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(SensorNonUniformityCorrectionBox::parse(&raw).is_err());
}

#[test]
fn disi_round_trips() {
    let boxed = DisparityInformationBox::new(vec![1], 128, 256, 300, 100);
    let raw = bytes_of(&boxed);
    let parsed = DisparityInformationBox::parse(&raw).expect("disi");
    assert_eq!(
        (
            parsed.parallax_zero(),
            parsed.parallax_scale(),
            parsed.dref(),
            parsed.wref()
        ),
        (128, 256, 300, 100)
    );
    assert_eq!(bytes_of(&parsed), raw);
    assert!(matches!(
        through_property(&raw),
        UncvProperty::DisparityInformation(_)
    ));
}

#[test]
fn field_interlace_description_is_shared_by_ilcp_and_ilce() {
    let description = FieldInterlaceDescription::new(InterlaceType::BothFields, true, false, true);
    let property = FieldInterlaceProperty::new(description);
    let raw = bytes_of(&property);
    let parsed = FieldInterlaceProperty::parse(&raw).expect("ilcp");
    assert_eq!(
        parsed.description().interlace_type(),
        InterlaceType::BothFields
    );
    assert!(parsed.description().interleaved());
    assert!(!parsed.description().first_field_type());
    assert!(parsed.description().bottom_first());
    assert_eq!(bytes_of(&parsed), raw);
    assert!(matches!(
        through_property(&raw),
        UncvProperty::FieldInterlace(_)
    ));

    let entry = SgpdEntry::Ilce(description);
    let mut body = vec![0u8; entry.wire_len()];
    entry.encode(&mut body).expect("encode");
    assert_eq!(body, [0x68]);
}

#[test]
fn the_registered_codes_name_the_new_groups() {
    assert_eq!(TrackGroupType::from_fourcc(*b"scvg").fourcc(), *b"scvg");
    assert!(!matches!(
        TrackGroupType::from_fourcc(*b"stvg"),
        TrackGroupType::Other(_)
    ));
    assert!(!matches!(
        SampleGroupType::from_fourcc(*b"ilce"),
        SampleGroupType::Other(_)
    ));
}
