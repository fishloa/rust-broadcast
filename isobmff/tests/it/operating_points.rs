//! The `oinf` operating points information: the item property on MPEG's own
//! multilayer HEIC conformance files, and the record built from its syntax
//! (ISO/IEC 14496-15:2017 9.6.2.2) with the optional rate fields and a
//! scalability mask that selects dimension identifiers.

use broadcast_core::{Parse, Serialize};
use isobmff::image::ItemProperty;
use isobmff::operating_points::{
    LayerDependency, OperatingPoint, OperatingPointBitRate, OperatingPointFrameRate,
    OperatingPointLayer, OperatingPointProfileTierLevel, OperatingPointsInformationProperty,
    OperatingPointsRecord,
};
use isobmff::sample_groups::SgpdEntry;
use test_fixtures as fixtures;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn found(file: &[u8], code: &[u8; 4]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for at in 4..file.len().saturating_sub(4) {
        if &file[at..at + 4] != code {
            continue;
        }
        let size =
            u32::from_be_bytes([file[at - 4], file[at - 3], file[at - 2], file[at - 1]]) as usize;
        if size >= 12 && at - 4 + size <= file.len() && size < 4096 {
            out.push(file[at - 4..at - 4 + size].to_vec());
        }
    }
    out
}

#[test]
fn oinf_on_the_multilayer_heic_conformance_files() {
    let Some(root) = fixtures::conformance("isobmff operating_points") else {
        return;
    };
    let dir = root.join("data/file_features/published/heif");
    let mut seen = 0;
    for name in [
        "multilayer001.heic",
        "multilayer002.heic",
        "multilayer004.heic",
    ] {
        let file = std::fs::read(dir.join(name)).expect("heic");
        for raw in found(&file, b"oinf") {
            let ItemProperty::Oinf(property) = ItemProperty::parse_box(&raw).expect("property")
            else {
                continue;
            };
            assert_eq!(bytes_of(&property), raw, "{name}");
            let record = property.record();
            assert!(!record.profile_tier_levels().is_empty(), "{name}");
            assert!(!record.operating_points().is_empty(), "{name}");
            for point in record.operating_points() {
                assert!(point.max_pic_width >= point.min_pic_width);
                assert!(
                    point
                        .layers
                        .iter()
                        .all(|l| usize::from(l.ptl_idx) <= record.profile_tier_levels().len())
                );
            }
            for layer in record.layers() {
                assert_eq!(
                    layer.dimension_identifiers.len(),
                    record.scalability_mask().count_ones() as usize
                );
            }
            assert!(property.trailing().is_empty(), "{name}");
            seen += 1;
        }
    }
    assert!(seen >= 3, "only {seen} oinf properties parsed");
}

fn record() -> OperatingPointsRecord {
    let ptl = |idc, level| {
        OperatingPointProfileTierLevel::new(1, true, idc, 0x6000_0000, 0x0000_9000_0000_u64, level)
    };
    let mut first = OperatingPoint::new(
        1,
        5,
        vec![
            OperatingPointLayer::new(1, 0, true, false),
            OperatingPointLayer::new(2, 63, false, true),
        ],
        [320, 180, 1920, 1080],
        1,
        2,
    );
    first.reserved = 1;
    let mut rate = OperatingPointFrameRate::new(7680, 2);
    rate.reserved = 0x2A;
    first.frame_rate = Some(rate);
    first.bit_rate = Some(OperatingPointBitRate::new(8_000_000, 4_000_000));
    OperatingPointsRecord::new(
        0b101,
        vec![ptl(1, 93), ptl(2, 120)],
        vec![first, OperatingPoint::new(0, 0, vec![], [1, 1, 1, 1], 0, 0)],
        vec![
            LayerDependency::new(0, vec![], vec![0, 9]),
            LayerDependency::new(1, vec![0], vec![1, 7]),
        ],
    )
}

#[test]
fn the_record_round_trips_through_the_property_and_the_sample_group() {
    let record = record();
    let raw = bytes_of(&record);
    assert_eq!(OperatingPointsRecord::parse(&raw).expect("record"), record);
    assert_eq!(
        bytes_of(&OperatingPointsRecord::parse(&raw).expect("record")),
        raw
    );

    let property = OperatingPointsInformationProperty::new(record.clone());
    let boxed = bytes_of(&property);
    let ItemProperty::Oinf(parsed) = ItemProperty::parse_box(&boxed).expect("property") else {
        panic!("not typed");
    };
    assert_eq!(parsed.record(), &record);
    assert_eq!(bytes_of(&parsed), boxed);

    let entry = SgpdEntry::Oinf(record);
    let mut body = vec![0u8; entry.wire_len()];
    entry.encode(&mut body).expect("encode");
    assert_eq!(body, raw);
}

#[test]
fn a_record_with_the_wrong_dimension_count_is_refused_on_write() {
    let mut bad = record();
    let layers = vec![LayerDependency::new(0, vec![], vec![1])];
    bad = OperatingPointsRecord::new(bad.scalability_mask(), vec![], vec![], layers);
    let mut out = vec![0u8; bad.serialized_len()];
    assert!(bad.serialize_into(&mut out).is_err());
}

#[test]
fn a_record_that_overruns_is_refused() {
    let raw = bytes_of(&record());
    assert!(OperatingPointsRecord::parse(&raw[..raw.len() - 1]).is_err());
    let mut hostile = raw.clone();
    hostile[3 + 12 * 2] = 0xFF;
    hostile[4 + 12 * 2] = 0xFF;
    assert!(OperatingPointsRecord::parse(&hostile).is_err());
}
