use super::*;

use alloc::vec;

fn build_sat(stid: u8, table_count: u16, body: &SatBody) -> Vec<u8> {
    let sat = SatSection::new(
        stid,
        true,
        table_count,
        crate::tables::SectionVersion::new(5, true, 0, 0),
        body.clone(),
    );
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    buf
}

fn build_sat_private_indicator_false(stid: u8, body: &SatBody) -> Vec<u8> {
    let sat = SatSection::new(
        stid,
        false,
        0,
        crate::tables::SectionVersion::new(5, true, 0, 0),
        body.clone(),
    );
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    buf
}

#[test]
fn parse_raw_body() {
    let body_data = [0xAA, 0xBB, 0xCC, 0xDD];
    let bytes = build_sat(7, 0, &SatBody::Raw(body_data.to_vec()));
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 7);
    assert_eq!(sat.kind(), None);
    assert_eq!(sat.body, SatBody::Raw(body_data.to_vec()));
}

#[test]
fn section_length_high_nibble_is_written_for_a_300_byte_body() {
    let body_data = vec![0xAAu8; 300];
    let bytes = build_sat(7, 0, &SatBody::Raw(body_data.clone()));

    assert_eq!(bytes[1], 0xF1);
    assert_eq!(bytes[2], 0x36);

    let sat = SatSection::parse(&bytes).expect("reparse");
    assert_eq!(sat.body, SatBody::Raw(body_data));
}

#[test]
fn private_indicator_false_round_trip() {
    let body = SatBody::TimeAssociation(TimeAssociationBody {
        association_type: AssociationType::UtcWithoutLeap,
        leap_info: None,
        ncr_base: 0,
        ncr_ext: 0,
        association_timestamp_seconds: 0,
        association_timestamp_nanoseconds: 0,
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        ncr_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat_private_indicator_false(2, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    assert!(!sat.private_indicator);
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(
        bytes, buf2,
        "byte-exact round-trip with private_indicator=false"
    );
}

#[test]
fn parse_position_v3_discriminant() {
    let body = SatBody::PositionV3(PositionV3Body {
        oem_version_major: 1,
        oem_version_minor: 0,
        creation_date_year: 25,
        creation_date_day: 100,
        creation_date_day_fraction: 0,
        satellites: Vec::new(),
        creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(4, 0x1A3, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 4);
    assert_eq!(sat.kind(), Some(SatTableId::PositionV3));
    assert_eq!(sat.table_count, 0x1A3);
}

#[test]
fn time_association_round_trip() {
    let body = SatBody::TimeAssociation(TimeAssociationBody {
        association_type: AssociationType::UtcWithLeap,
        leap_info: Some(LeapInfo {
            leap59: true,
            leap61: false,
            pastleap59: false,
            pastleap61: true,
        }),
        ncr_base: 0x0000_AAAA_AAAA_u64,
        ncr_ext: 0x1AA,
        association_timestamp_seconds: 0x12345678_9ABCDEF0,
        association_timestamp_nanoseconds: 0xDEADBEEF,
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        ncr_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(2, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::TimeAssociation(ta) => {
            assert_eq!(ta.association_type, AssociationType::UtcWithLeap);
            let li = ta.leap_info.as_ref().unwrap();
            assert!(li.leap59);
            assert!(!li.leap61);
            assert!(!li.pastleap59);
            assert!(li.pastleap61);
            assert_eq!(ta.ncr_base, 0x0000_AAAA_AAAA);
            assert_eq!(ta.ncr_ext, 0x1AA);
            assert_eq!(ta.association_timestamp_seconds, 0x12345678_9ABCDEF0);
            assert_eq!(ta.association_timestamp_nanoseconds, 0xDEADBEEF);
        }
        other => panic!("expected TimeAssociation, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact re-serialize");
}

#[test]
fn position_v2_orbital_round_trip() {
    let body = SatBody::PositionV2(PositionV2Body {
        satellites: vec![PositionV2Satellite {
            satellite_id: 0x123456,
            position: PositionSystem::Orbital {
                orbital_position: 0x1234,
                west_east_flag: true,
                reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(0, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::PositionV2(pv2) => {
            assert_eq!(pv2.satellites.len(), 1);
            assert_eq!(pv2.satellites[0].satellite_id, 0x123456);
            match &pv2.satellites[0].position {
                PositionSystem::Orbital {
                    orbital_position,
                    west_east_flag,
                    ..
                } => {
                    assert_eq!(*orbital_position, 0x1234);
                    assert!(*west_east_flag);
                }
                other => panic!("expected Orbital, got {other:?}"),
            }
        }
        other => panic!("expected PositionV2, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact re-serialize");
}

#[test]
fn beamhopping_mode0_round_trip() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![BeamhoppingPlan {
            beamhopping_time_plan_id: 0xDEADBEEF,
            time_plan_mode: TimePlanMode::DwellOnTime,
            time_of_application_base: 0x0000_AAAA_AAAA,
            time_of_application_ext: 0x100,
            cycle_duration_base: 0x0000_5555_5555,
            cycle_duration_ext: 0x080,
            mode: BeamhoppingMode::Mode0 {
                dwell_duration_base: 0x0000_1111_1111,
                dwell_duration_ext: 0x111,
                on_time_base: 0x0000_2222_2222,
                on_time_ext: 0x022,
                dwell_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
                on_time_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_mode: ReservedZero::from_bits(0),
            time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
            cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::BeamhoppingTimePlan(bhp) => {
            assert_eq!(bhp.plans.len(), 1);
            assert_eq!(bhp.plans[0].beamhopping_time_plan_id, 0xDEADBEEF);
            assert_eq!(bhp.plans[0].time_plan_mode, TimePlanMode::DwellOnTime);
            match &bhp.plans[0].mode {
                BeamhoppingMode::Mode0 {
                    dwell_duration_base,
                    ..
                } => {
                    assert_eq!(*dwell_duration_base, 0x0000_1111_1111);
                }
                other => panic!("expected Mode0, got {other:?}"),
            }
        }
        other => panic!("expected BeamhoppingTimePlan, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact re-serialize");
}

/// Regression for r02-W14: a `plan_length` shorter than the fixed +
/// mode-specific fields the plan actually carries must be rejected, not
/// silently accepted with the cursor moved backwards into the plan's
/// own body (which would then be misread as a second, fabricated plan).
#[test]
fn beamhopping_plan_length_shorter_than_fields_is_rejected() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![BeamhoppingPlan {
            beamhopping_time_plan_id: 0xDEAD_BEEF,
            time_plan_mode: TimePlanMode::DwellOnTime,
            time_of_application_base: 0x0000_AAAA_AAAA,
            time_of_application_ext: 0x100,
            cycle_duration_base: 0x0000_5555_5555,
            cycle_duration_ext: 0x080,
            mode: BeamhoppingMode::Mode0 {
                dwell_duration_base: 0x0000_1111_1111,
                dwell_duration_ext: 0x111,
                on_time_base: 0x0000_2222_2222,
                on_time_ext: 0x022,
                dwell_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
                on_time_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_mode: ReservedZero::from_bits(0),
            time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
            cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
    });
    let mut bytes = build_sat(3, 0, &body);

    // Locate `beamhopping_time_plan_id` (0xDEADBEEF) on the wire; the
    // next 16 bits are `reserved(4)` + `plan_length(12)`.
    let marker = [0xDEu8, 0xAD, 0xBE, 0xEF];
    let id_pos = bytes
        .windows(4)
        .position(|w| w == marker)
        .expect("beamhopping_time_plan_id marker found");
    let plan_length_pos = id_pos + 4;
    // Zero the plan_length (keep the top reserved nibble as-is): far
    // shorter than the fixed+Mode0 fields that actually follow.
    bytes[plan_length_pos] &= 0xF0;
    bytes[plan_length_pos + 1] = 0x00;

    let err = SatSection::parse(&bytes).unwrap_err();
    assert!(
        matches!(err, Error::BufferTooShort(broadcast_core::error::BufferTooShort { what, .. }) if what.contains("plan_length")),
        "expected a plan_length error, got {err:?}"
    );
}

/// A `plan_length` larger than the fields the plan carries left bytes that
/// no field holds: the serialiser could not write them back, so the
/// section found by the table sweep (valid CRC, `plan_length` 691) is
/// rejected.
#[test]
fn beamhopping_plan_length_longer_than_fields_is_rejected() {
    let bytes = [
        0x4D, 0xF0, 0x35, 0x0F, 0x5B, 0x11, 0x11, 0x0D, 0xC5, 0x90, 0x31, 0x7B, 0xA7, 0xA2, 0xB3,
        0xE6, 0xFF, 0x7A, 0xB0, 0xAD, 0x1C, 0x06, 0xBA, 0x29, 0xD3, 0xE0, 0x37, 0x1B, 0xE3, 0xA8,
        0x37, 0x59, 0x5F, 0x1B, 0x67, 0x05, 0x89, 0xCA, 0xB7, 0xBE, 0x43, 0xB5, 0x38, 0x8C, 0xAB,
        0xEC, 0x19, 0x47, 0x7F, 0x69, 0x77, 0xE7, 0x9B, 0xDE, 0xFC, 0x7C,
    ];
    let err = SatSection::parse(&bytes).unwrap_err();
    assert!(
        matches!(err, Error::BufferTooShort(broadcast_core::error::BufferTooShort { what, .. }) if what.contains("plan_length longer")),
        "expected a plan_length error, got {err:?}"
    );
}

#[test]
fn beamhopping_bytes_after_the_last_plan_are_rejected() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody { plans: Vec::new() });
    let mut bytes = build_sat(3, 0, &body);
    let crc_at = bytes.len() - CRC_LEN;
    bytes.splice(crc_at..crc_at, [0xAA, 0xBB, 0xCC]);
    bytes[2] += 3;
    let err = SatSection::parse(&bytes).unwrap_err();
    assert!(
        matches!(err, Error::BufferTooShort(broadcast_core::error::BufferTooShort { what, .. }) if what.contains("trailing body bytes")),
        "expected a trailing-bytes error, got {err:?}"
    );
}

#[test]
fn reserved_discriminant_has_no_kind() {
    let bytes = build_sat(7, 0, &SatBody::Raw(Vec::new()));
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 7);
    assert_eq!(sat.kind(), None);
}

#[test]
fn parse_rejects_wrong_tag() {
    let mut bytes = build_sat(0, 0, &SatBody::Raw(vec![1, 2, 3]));
    bytes[0] = 0x40;
    assert!(matches!(
        SatSection::parse(&bytes).unwrap_err(),
        Error::UnexpectedTableId { table_id: 0x40, .. }
    ));
}

#[test]
fn rejects_short_buffer() {
    assert!(matches!(
        SatSection::parse(&[0x4D, 0xF0]).unwrap_err(),
        Error::BufferTooShort(broadcast_core::error::BufferTooShort {
            what: "SatSection",
            ..
        })
    ));
}

#[test]
fn serialize_round_trip_raw() {
    let body_data = vec![0x01, 0x02, 0x03, 0x04, 0x05];
    let sat = SatSection::new(
        10,
        true,
        0x2FF,
        crate::tables::SectionVersion::new(5, true, 0, 0),
        SatBody::Raw(body_data.clone()),
    );
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    let re = SatSection::parse(&buf).unwrap();
    assert_eq!(re.body, SatBody::Raw(body_data));
    assert_eq!(re.table_count, 0x2FF);
}

#[test]
fn parse_handwritten_sat_raw() {
    let mut bytes: Vec<u8> = vec![
        0x4D, 0xF0, 0x0E, 0x1C, 0x00, 0xCB, 0x00, 0x00, 0x00, 0xAA, 0xBB, 0xCC, 0xDD,
    ];
    let crc = broadcast_common::crc32_mpeg2::compute(&bytes);
    bytes.extend_from_slice(&crc.to_be_bytes());
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 7);
    assert_eq!(sat.table_count, 0);
    assert_eq!(sat.version_number, 5);
    assert!(sat.current_next_indicator);
    match sat.body {
        SatBody::Raw(v) => assert_eq!(v, &[0xAA, 0xBB, 0xCC, 0xDD]),
        other => panic!("expected Raw, got {other:?}"),
    }
}

#[test]
fn beamhopping_multi_plan_round_trip() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![
            BeamhoppingPlan {
                beamhopping_time_plan_id: 0x11111111,
                time_plan_mode: TimePlanMode::DwellOnTime,
                time_of_application_base: 0x0000_AAAA_AAAA,
                time_of_application_ext: 0x100,
                cycle_duration_base: 0x0000_5555_5555,
                cycle_duration_ext: 0x080,
                mode: BeamhoppingMode::Mode0 {
                    dwell_duration_base: 0x0000_1111_1111,
                    dwell_duration_ext: 0x111,
                    on_time_base: 0x0000_2222_2222,
                    on_time_ext: 0x022,
                    dwell_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
                    on_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                },
                reserved_zero_future_use_4: ReservedZero::from_bits(0),
                reserved_zero_future_use_mode: ReservedZero::from_bits(0),
                time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
                cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            BeamhoppingPlan {
                beamhopping_time_plan_id: 0x22222222,
                time_plan_mode: TimePlanMode::DwellOnTime,
                time_of_application_base: 0x0000_BBBB_BBBB,
                time_of_application_ext: 0x000,
                cycle_duration_base: 0x0000_6666_6666,
                cycle_duration_ext: 0x090,
                mode: BeamhoppingMode::Mode0 {
                    dwell_duration_base: 0x0000_3333_3333,
                    dwell_duration_ext: 0x133,
                    on_time_base: 0x0000_4444_4444,
                    on_time_ext: 0x044,
                    dwell_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
                    on_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                },
                reserved_zero_future_use_4: ReservedZero::from_bits(0),
                reserved_zero_future_use_mode: ReservedZero::from_bits(0),
                time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
                cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
        ],
    });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::BeamhoppingTimePlan(bhp) => {
            assert_eq!(bhp.plans.len(), 2);
            assert_eq!(bhp.plans[0].beamhopping_time_plan_id, 0x11111111);
            assert_eq!(bhp.plans[1].beamhopping_time_plan_id, 0x22222222);
        }
        other => panic!("expected BeamhoppingTimePlan, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact multi-plan round-trip");
}

/// EN 300 468 v1.20.1 Table 11h semantics: when `metadata_flag == 0` the
/// usable_*_time flags are "not used", and when `interpolation_flag == 0`
/// the `interpolation_type`/`interpolation_degree` are "undefined and not
/// used" (v1.19.1: "reserved"). Whatever a sender puts there must survive
/// parse -> serialize byte-for-byte.
#[test]
fn position_v3_not_used_fields_round_trip_verbatim() {
    let sat_with = |flags: bool, md: Option<PositionV3Metadata>| PositionV3Satellite {
        satellite_id: 0x00_1234,
        usable_start_time_flag: flags,
        usable_stop_time_flag: flags,
        ephemeris_accel_flag: false,
        covariance_flag: false,
        metadata: md,
        ephemeris_data: Vec::new(),
        covariance: None,
        reserved_zero_future_use: ReservedZero::from_bits(0),
    };
    let md = PositionV3Metadata {
        total_start_time_year: 26,
        total_start_time_day: 1,
        total_start_time_day_fraction: 0,
        total_stop_time_year: 27,
        total_stop_time_day: 2,
        total_stop_time_day_fraction: 0,
        interpolation_flag: false,
        interpolation_type: InterpolationType::ReservedOther(6),
        interpolation_degree: 5,
        usable_start_time: None,
        usable_stop_time: None,
        total_start_time_reserved_zero_future_use: ReservedZero::from_bits(0),
        total_stop_time_reserved_zero_future_use: ReservedZero::from_bits(0),
        reserved_zero_future_use: ReservedZero::from_bits(0),
    };
    let body = SatBody::PositionV3(PositionV3Body {
        oem_version_major: 1,
        oem_version_minor: 0,
        creation_date_year: 26,
        creation_date_day: 1,
        creation_date_day_fraction: 0,
        // Satellite 1: metadata_flag == 0 but both usable flags set.
        // Satellite 2: interpolation_flag == 0 with a non-zero type/degree.
        satellites: vec![sat_with(true, None), sat_with(false, Some(md))],
        creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(4, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    let SatBody::PositionV3(v3) = &sat.body else {
        panic!("expected PositionV3");
    };
    assert!(v3.satellites[0].usable_start_time_flag && v3.satellites[0].usable_stop_time_flag);
    assert!(v3.satellites[0].metadata.is_none());
    let md = v3.satellites[1].metadata.as_ref().unwrap();
    assert!(!md.interpolation_flag);
    assert_eq!(md.interpolation_type, InterpolationType::ReservedOther(6));
    assert_eq!(md.interpolation_degree, 5);
    let mut out = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut out).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn position_v3_one_sat_with_metadata_round_trip() {
    let body = SatBody::PositionV3(PositionV3Body {
        oem_version_major: 2,
        oem_version_minor: 1,
        creation_date_year: 26,
        creation_date_day: 42,
        creation_date_day_fraction: 0,
        satellites: vec![PositionV3Satellite {
            satellite_id: 0xABCDEF,
            usable_start_time_flag: true,
            usable_stop_time_flag: false,
            ephemeris_accel_flag: false,
            covariance_flag: false,
            metadata: Some(PositionV3Metadata {
                total_start_time_year: 26,
                total_start_time_day: 1,
                total_start_time_day_fraction: 0,
                total_stop_time_year: 27,
                total_stop_time_day: 100,
                total_stop_time_day_fraction: 0,
                interpolation_flag: true,
                interpolation_type: InterpolationType::Linear,
                interpolation_degree: 2,
                usable_start_time: Some(UsableTime {
                    year: 26,
                    day: 10,
                    day_fraction: 0,
                    reserved_zero_future_use: ReservedZero::from_bits(0),
                }),
                usable_stop_time: None,
                total_start_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                total_stop_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }),
            ephemeris_data: Vec::new(),
            covariance: None,
            reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
        creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(4, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::PositionV3(v3) => {
            assert_eq!(v3.satellites.len(), 1);
            assert_eq!(v3.satellites[0].satellite_id, 0xABCDEF);
            let md = v3.satellites[0].metadata.as_ref().unwrap();
            assert!(md.interpolation_flag);
            assert_eq!(md.interpolation_type, InterpolationType::Linear);
            assert_eq!(md.interpolation_degree, 2);
            assert!(md.usable_start_time.is_some());
        }
        other => panic!("expected PositionV3, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact PositionV3 round-trip");
}

#[test]
fn cell_fragment_round_trip() {
    let body = SatBody::CellFragment(CellFragmentBody {
        fragments: vec![CellFragment {
            cell_fragment_id: 0x11223344,
            first_occurrence: true,
            last_occurrence: false,
            centre: Some(CellCentre {
                centre_latitude: 1000,
                centre_longitude: -2000,
                max_distance: 500000,
                reserved_zero_future_use_4: ReservedZero::from_bits(0),
                reserved_zero_future_use_5: ReservedZero::from_bits(0),
                reserved_zero_future_use_6: ReservedZero::from_bits(0),
            }),
            delivery_system_ids: vec![0x55667788],
            new_delivery_systems: vec![NewDeliverySystem {
                new_delivery_system_id: 0xAABBCCDD,
                time_of_application_base: 0x0000_1234_5678,
                time_of_application_ext: 0x100,
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }],
            obsolescent_delivery_systems: vec![ObsolescentDeliverySystem {
                obsolescent_delivery_system_id: 0xEEFF0011,
                time_of_obsolescence_base: 0x0000_9ABC_DEF0,
                time_of_obsolescence_ext: 0x1FF,
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }],
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_new: ReservedZero::from_bits(0),
            reserved_zero_future_use_obsolescent: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(1, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::CellFragment(cf) => {
            assert_eq!(cf.fragments.len(), 1);
            assert_eq!(cf.fragments[0].cell_fragment_id, 0x11223344);
            assert!(cf.fragments[0].first_occurrence);
            assert!(cf.fragments[0].centre.is_some());
            assert_eq!(cf.fragments[0].delivery_system_ids.len(), 1);
            assert_eq!(cf.fragments[0].new_delivery_systems.len(), 1);
            assert_eq!(cf.fragments[0].obsolescent_delivery_systems.len(), 1);
        }
        other => panic!("expected CellFragment, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact CellFragment round-trip");
}

#[test]
fn beamhopping_mode1_round_trip() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![BeamhoppingPlan {
            beamhopping_time_plan_id: 0x12345678,
            time_plan_mode: TimePlanMode::Bitmap,
            time_of_application_base: 0x0000_AAAA_AAAA,
            time_of_application_ext: 0x100,
            cycle_duration_base: 0x0000_5555_5555,
            cycle_duration_ext: 0x080,
            mode: BeamhoppingMode::Mode1 {
                bit_map_size: 8,
                current_slot: 3,
                slot_transmission_on: vec![true, false, true, true, false, false, true, false],
                reserved_zero_future_use_size: ReservedZero::from_bits(0),
                reserved_zero_future_use_slot: ReservedZero::from_bits(0),
            },
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_mode: ReservedZero::from_bits(0),
            time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
            cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::BeamhoppingTimePlan(bhp) => {
            assert_eq!(bhp.plans.len(), 1);
            assert_eq!(bhp.plans[0].time_plan_mode, TimePlanMode::Bitmap);
            match &bhp.plans[0].mode {
                BeamhoppingMode::Mode1 {
                    bit_map_size,
                    current_slot,
                    slot_transmission_on,
                    ..
                } => {
                    assert_eq!(*bit_map_size, 8);
                    assert_eq!(*current_slot, 3);
                    assert_eq!(
                        slot_transmission_on,
                        &[true, false, true, true, false, false, true, false]
                    );
                }
                other => panic!("expected Mode1, got {other:?}"),
            }
        }
        other => panic!("expected BeamhoppingTimePlan, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact Mode1 round-trip");
}

#[test]
fn beamhopping_mode2_round_trip() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![BeamhoppingPlan {
            beamhopping_time_plan_id: 0x87654321,
            time_plan_mode: TimePlanMode::GridRevisitSleep,
            time_of_application_base: 0x0000_BBBB_BBBB,
            time_of_application_ext: 0x000,
            cycle_duration_base: 0x0000_6666_6666,
            cycle_duration_ext: 0x090,
            mode: BeamhoppingMode::Mode2 {
                grid_size_base: 0x0000_1111_1111,
                grid_size_ext: 0x111,
                revisit_duration_base: 0x0000_2222_2222,
                revisit_duration_ext: 0x022,
                sleep_time_base: 0x0000_3333_3333,
                sleep_time_ext: 0x133,
                sleep_duration_base: 0x0000_4444_4444,
                sleep_duration_ext: 0x044,
                grid_size_reserved_zero_future_use: ReservedZero::from_bits(0),
                revisit_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
                sleep_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                sleep_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_mode: ReservedZero::from_bits(0),
            time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
            cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::BeamhoppingTimePlan(bhp) => {
            assert_eq!(bhp.plans.len(), 1);
            assert_eq!(bhp.plans[0].time_plan_mode, TimePlanMode::GridRevisitSleep);
            match &bhp.plans[0].mode {
                BeamhoppingMode::Mode2 { grid_size_base, .. } => {
                    assert_eq!(*grid_size_base, 0x0000_1111_1111);
                }
                other => panic!("expected Mode2, got {other:?}"),
            }
        }
        other => panic!("expected BeamhoppingTimePlan, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact Mode2 round-trip");
}

#[test]
fn beamhopping_reserved_mode_round_trip() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![
            BeamhoppingPlan {
                beamhopping_time_plan_id: 0x11111111,
                time_plan_mode: TimePlanMode::DwellOnTime,
                time_of_application_base: 0x0000_AAAA_AAAA,
                time_of_application_ext: 0x100,
                cycle_duration_base: 0x0000_5555_5555,
                cycle_duration_ext: 0x080,
                mode: BeamhoppingMode::Mode0 {
                    dwell_duration_base: 0x0000_1111_1111,
                    dwell_duration_ext: 0x111,
                    on_time_base: 0x0000_2222_2222,
                    on_time_ext: 0x022,
                    dwell_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
                    on_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                },
                reserved_zero_future_use_4: ReservedZero::from_bits(0),
                reserved_zero_future_use_mode: ReservedZero::from_bits(0),
                time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
                cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            BeamhoppingPlan {
                beamhopping_time_plan_id: 0x22222222,
                time_plan_mode: TimePlanMode::Reserved(3),
                time_of_application_base: 0x0000_CCCC_CCCC,
                time_of_application_ext: 0x100,
                cycle_duration_base: 0x0000_DDDD_DDDD,
                cycle_duration_ext: 0x000,
                mode: BeamhoppingMode::Reserved(vec![0xAA, 0xBB, 0xCC]),
                reserved_zero_future_use_4: ReservedZero::from_bits(0),
                reserved_zero_future_use_mode: ReservedZero::from_bits(0),
                time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
                cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
        ],
    });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::BeamhoppingTimePlan(bhp) => {
            assert_eq!(bhp.plans.len(), 2);
            assert_eq!(bhp.plans[0].time_plan_mode, TimePlanMode::DwellOnTime);
            assert_eq!(bhp.plans[1].time_plan_mode, TimePlanMode::Reserved(3));
            match &bhp.plans[1].mode {
                BeamhoppingMode::Reserved(v) => {
                    assert_eq!(v, &[0xAA, 0xBB, 0xCC]);
                }
                other => panic!("expected Reserved, got {other:?}"),
            }
        }
        other => panic!("expected BeamhoppingTimePlan, got {other:?}"),
    }
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2, "byte-exact Reserved mode round-trip");
}

#[test]
fn cell_fragment_truncated_dsid_count() {
    let body = SatBody::CellFragment(CellFragmentBody {
        fragments: vec![CellFragment {
            cell_fragment_id: 1,
            first_occurrence: false,
            last_occurrence: false,
            centre: None,
            delivery_system_ids: vec![0x11111111],
            new_delivery_systems: Vec::new(),
            obsolescent_delivery_systems: Vec::new(),
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_new: ReservedZero::from_bits(0),
            reserved_zero_future_use_obsolescent: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(1, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    let mut buf2 = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf2).unwrap();
    assert_eq!(bytes, buf2);

    let corrupt_sat = SatSection::new(
        1,
        true,
        0,
        crate::tables::SectionVersion::new(5, true, 0, 0),
        SatBody::CellFragment(CellFragmentBody {
            fragments: vec![CellFragment {
                cell_fragment_id: 1,
                first_occurrence: false,
                last_occurrence: false,
                centre: None,
                delivery_system_ids: vec![0x11111111; 50],
                new_delivery_systems: Vec::new(),
                obsolescent_delivery_systems: Vec::new(),
                reserved_zero_future_use_4: ReservedZero::from_bits(0),
                reserved_zero_future_use_new: ReservedZero::from_bits(0),
                reserved_zero_future_use_obsolescent: ReservedZero::from_bits(0),
            }],
        }),
    );
    let mut corrupt_buf = vec![0u8; corrupt_sat.serialized_len()];
    corrupt_sat.serialize_into(&mut corrupt_buf).unwrap();
    let section_length = (corrupt_buf.len() - SECTION_LENGTH_PREFIX) as u16;
    corrupt_buf[1] = 0x80 | 0x40 | 0x30 | ((section_length >> 8) as u8 & 0x0F);
    corrupt_buf[2] = (section_length & 0xFF) as u8;
    let crc_end = corrupt_buf.len();
    let crc = broadcast_common::crc32_mpeg2::compute(&corrupt_buf[..crc_end - CRC_LEN]);
    corrupt_buf[crc_end - CRC_LEN..crc_end].copy_from_slice(&crc.to_be_bytes());
    let original_len = corrupt_buf.len();
    corrupt_buf.truncate(original_len - 100);
    let sl = (corrupt_buf.len() - SECTION_LENGTH_PREFIX) as u16;
    corrupt_buf[1] = (corrupt_buf[1] & 0xF0) | ((sl >> 8) as u8 & 0x0F);
    corrupt_buf[2] = (sl & 0xFF) as u8;
    let crc_end = corrupt_buf.len();
    let crc2 = broadcast_common::crc32_mpeg2::compute(&corrupt_buf[..crc_end - CRC_LEN]);
    corrupt_buf[crc_end - CRC_LEN..crc_end].copy_from_slice(&crc2.to_be_bytes());
    assert!(matches!(
        &(SatSection::parse(&corrupt_buf)),
        Err(crate::error::Error::BufferTooShort(..))
    ));
}

#[test]
fn beamhopping_mode1_truncated_bit_map_size() {
    let corrupt_sat = SatSection::new(
        3,
        true,
        0,
        crate::tables::SectionVersion::new(5, true, 0, 0),
        SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
            plans: vec![BeamhoppingPlan {
                beamhopping_time_plan_id: 1,
                time_plan_mode: TimePlanMode::Bitmap,
                time_of_application_base: 0,
                time_of_application_ext: 0,
                cycle_duration_base: 0,
                cycle_duration_ext: 0,
                mode: BeamhoppingMode::Mode1 {
                    bit_map_size: 200,
                    current_slot: 0,
                    slot_transmission_on: vec![true; 200],
                    reserved_zero_future_use_size: ReservedZero::from_bits(0),
                    reserved_zero_future_use_slot: ReservedZero::from_bits(0),
                },
                reserved_zero_future_use_4: ReservedZero::from_bits(0),
                reserved_zero_future_use_mode: ReservedZero::from_bits(0),
                time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
                cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
            }],
        }),
    );
    let mut corrupt_buf = vec![0u8; corrupt_sat.serialized_len()];
    corrupt_sat.serialize_into(&mut corrupt_buf).unwrap();
    let original_len = corrupt_buf.len();
    let truncate_at = HEADER_LEN + 20;
    assert!(
        truncate_at + CRC_LEN < original_len,
        "fixture must be large enough to truncate meaningfully"
    );
    {
        corrupt_buf.truncate(truncate_at + CRC_LEN);
        let sl = (corrupt_buf.len() - SECTION_LENGTH_PREFIX) as u16;
        corrupt_buf[1] = (corrupt_buf[1] & 0xF0) | ((sl >> 8) as u8 & 0x0F);
        corrupt_buf[2] = (sl & 0xFF) as u8;
        let crc_end = corrupt_buf.len();
        let crc = broadcast_common::crc32_mpeg2::compute(&corrupt_buf[..crc_end - CRC_LEN]);
        corrupt_buf[crc_end - CRC_LEN..crc_end].copy_from_slice(&crc.to_be_bytes());
        assert!(matches!(
            &(SatSection::parse(&corrupt_buf)),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }
}

#[test]
fn position_v3_truncated_ephemeris_data_count() {
    let corrupt_sat = SatSection::new(
        4,
        true,
        0,
        crate::tables::SectionVersion::new(5, true, 0, 0),
        SatBody::PositionV3(PositionV3Body {
            oem_version_major: 1,
            oem_version_minor: 0,
            creation_date_year: 25,
            creation_date_day: 1,
            creation_date_day_fraction: 0,
            satellites: vec![PositionV3Satellite {
                satellite_id: 1,
                usable_start_time_flag: false,
                usable_stop_time_flag: false,
                ephemeris_accel_flag: false,
                covariance_flag: false,
                metadata: None,
                ephemeris_data: vec![
                    EphemerisData {
                        epoch_year: 25,
                        epoch_day: 1,
                        epoch_day_fraction: 0,
                        ephemeris_x: 0,
                        ephemeris_y: 0,
                        ephemeris_z: 0,
                        ephemeris_x_dot: 0,
                        ephemeris_y_dot: 0,
                        ephemeris_z_dot: 0,
                        acceleration: None,
                        reserved_zero_future_use: ReservedZero::from_bits(0),
                    };
                    5
                ],
                covariance: None,
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }],
            creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
        }),
    );
    let mut corrupt_buf = vec![0u8; corrupt_sat.serialized_len()];
    corrupt_sat.serialize_into(&mut corrupt_buf).unwrap();
    let original_len = corrupt_buf.len();
    let truncate_at = HEADER_LEN + 30;
    assert!(
        truncate_at + CRC_LEN < original_len,
        "fixture must be large enough to truncate meaningfully"
    );
    {
        corrupt_buf.truncate(truncate_at + CRC_LEN);
        let sl = (corrupt_buf.len() - SECTION_LENGTH_PREFIX) as u16;
        corrupt_buf[1] = (corrupt_buf[1] & 0xF0) | ((sl >> 8) as u8 & 0x0F);
        corrupt_buf[2] = (sl & 0xFF) as u8;
        let crc_end = corrupt_buf.len();
        let crc = broadcast_common::crc32_mpeg2::compute(&corrupt_buf[..crc_end - CRC_LEN]);
        corrupt_buf[crc_end - CRC_LEN..crc_end].copy_from_slice(&crc.to_be_bytes());
        assert!(matches!(
            &(SatSection::parse(&corrupt_buf)),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }
}

#[test]
fn hand_byte_time_association() {
    let body = SatBody::TimeAssociation(TimeAssociationBody {
        association_type: AssociationType::UtcWithoutLeap,
        leap_info: None,
        ncr_base: 0x0000_AAAA_AAAA_u64,
        ncr_ext: 0x1AA,
        association_timestamp_seconds: 0,
        association_timestamp_nanoseconds: 0,
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        ncr_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(2, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 2);
    match &sat.body {
        SatBody::TimeAssociation(ta) => {
            assert_eq!(ta.association_type, AssociationType::UtcWithoutLeap);
            assert_eq!(ta.ncr_base, 0x0000_AAAA_AAAA);
            assert_eq!(ta.ncr_ext, 0x1AA);
        }
        other => panic!("expected TimeAssociation, got {other:?}"),
    }
    assert_eq!((bytes[1] >> 6) & 1, 1);
    assert_eq!((bytes[3] >> 2) & 0x3F, 2);
}

#[test]
fn hand_byte_position_v2_orbital() {
    let body = SatBody::PositionV2(PositionV2Body {
        satellites: vec![PositionV2Satellite {
            satellite_id: 0x010203,
            position: PositionSystem::Orbital {
                orbital_position: 0x1920,
                west_east_flag: true,
                reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(0, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::PositionV2(pv2) => {
            assert_eq!(pv2.satellites[0].satellite_id, 0x010203);
            match &pv2.satellites[0].position {
                PositionSystem::Orbital {
                    orbital_position, ..
                } => {
                    assert_eq!(*orbital_position, 0x1920);
                }
                other => panic!("expected Orbital, got {other:?}"),
            }
        }
        other => panic!("expected PositionV2, got {other:?}"),
    }
    assert_eq!((bytes[3] >> 2) & 0x3F, 0);
}

#[test]
fn hand_byte_cell_fragment() {
    let body = SatBody::CellFragment(CellFragmentBody {
        fragments: vec![CellFragment {
            cell_fragment_id: 0xAABBCCDD,
            first_occurrence: false,
            last_occurrence: true,
            centre: None,
            delivery_system_ids: Vec::new(),
            new_delivery_systems: Vec::new(),
            obsolescent_delivery_systems: Vec::new(),
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_new: ReservedZero::from_bits(0),
            reserved_zero_future_use_obsolescent: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(1, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::CellFragment(cf) => {
            assert_eq!(cf.fragments[0].cell_fragment_id, 0xAABBCCDD);
            assert!(cf.fragments[0].last_occurrence);
        }
        other => panic!("expected CellFragment, got {other:?}"),
    }
    assert_eq!((bytes[3] >> 2) & 0x3F, 1);
}

#[test]
fn hand_byte_beamhopping_mode0() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![BeamhoppingPlan {
            beamhopping_time_plan_id: 0xDEADBEEF,
            time_plan_mode: TimePlanMode::DwellOnTime,
            time_of_application_base: 0,
            time_of_application_ext: 0,
            cycle_duration_base: 0,
            cycle_duration_ext: 0,
            mode: BeamhoppingMode::Mode0 {
                dwell_duration_base: 0,
                dwell_duration_ext: 0,
                on_time_base: 0,
                on_time_ext: 0,
                dwell_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
                on_time_reserved_zero_future_use: ReservedZero::from_bits(0),
            },
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_mode: ReservedZero::from_bits(0),
            time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
            cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
    });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::BeamhoppingTimePlan(bhp) => {
            assert_eq!(bhp.plans[0].beamhopping_time_plan_id, 0xDEADBEEF);
            assert_eq!(bhp.plans[0].time_plan_mode, TimePlanMode::DwellOnTime);
        }
        other => panic!("expected BeamhoppingTimePlan, got {other:?}"),
    }
    assert_eq!((bytes[3] >> 2) & 0x3F, 3);
}

#[test]
fn hand_byte_position_v3() {
    let body = SatBody::PositionV3(PositionV3Body {
        oem_version_major: 1,
        oem_version_minor: 2,
        creation_date_year: 26,
        creation_date_day: 42,
        creation_date_day_fraction: 0,
        satellites: Vec::new(),
        creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(4, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::PositionV3(v3) => {
            assert_eq!(v3.oem_version_major, 1);
            assert_eq!(v3.oem_version_minor, 2);
        }
        other => panic!("expected PositionV3, got {other:?}"),
    }
    assert_eq!((bytes[3] >> 2) & 0x3F, 4);
}

// ── Hand-built byte-literal anchor tests ──────────────────────────────────
// Each constructs a wire byte array by hand (no serializer) and verifies
// that the bit-packed parser maps fields to the expected bit positions.
// Re-serialization must then produce byte-identical output.

fn crc_section(bytes: &[u8]) -> Vec<u8> {
    let mut v = bytes.to_vec();
    let crc = broadcast_common::crc32_mpeg2::compute(&v);
    v.extend_from_slice(&crc.to_be_bytes());
    v
}

#[test]
fn hand_built_time_association_anchor() {
    // section_length = body_len(19) + 10 = 29 = 0x001D
    // Bit breakdown in body (association_type=0, ncr_base=1, all else 0):
    //   [0:3]   association_type(4)=0
    //   [4:7]   reserved/ncr_leap(4)=0
    //   [8:40]  ncr_base(33)=1    →  LSB lands at bit 40 → byte 5 bit 7
    //   [41:46] skip(6)
    //   [47:55] ncr_ext(9)=0
    //   [56:119] timestamp_seconds(64)=0
    //   [120:151] timestamp_nanoseconds(32)=0
    let bytes = crc_section(&[
        0x4D, 0xF0, 0x1D, 0x08, 0x00, 0xCB, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 2);
    match &sat.body {
        SatBody::TimeAssociation(ta) => {
            assert_eq!(ta.association_type, AssociationType::UtcWithoutLeap);
            assert_eq!(ta.ncr_base, 1);
            assert_eq!(ta.ncr_ext, 0);
            assert_eq!(ta.association_timestamp_seconds, 0);
            assert_eq!(ta.association_timestamp_nanoseconds, 0);
        }
        other => panic!("expected TimeAssociation, got {other:?}"),
    }
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes, "byte-identical re-serialize");
}

#[test]
fn hand_built_position_v2_orbital_anchor() {
    // section_length = body_len(7) + 10 = 17 = 0x0011
    // Bit breakdown in body (one satellite, orbital position):
    //   [0:23]   satellite_id(24)=0x010203
    //   [24:30]  skip(7)
    //   [31]     position_system(1)=0 → orbital
    //   [32:47]  orbital_position(16)=0x1234
    //   [48]     west_east_flag(1)=1
    //   [49:55]  skip(7)
    let bytes = crc_section(&[
        0x4D, 0xF0, 0x11, 0x00, 0x00, 0xCB, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x00, 0x12, 0x34,
        0x80,
    ]);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 0);
    match &sat.body {
        SatBody::PositionV2(pv2) => {
            assert_eq!(pv2.satellites.len(), 1);
            let s = &pv2.satellites[0];
            assert_eq!(s.satellite_id, 0x010203);
            match &s.position {
                PositionSystem::Orbital {
                    orbital_position,
                    west_east_flag,
                    ..
                } => {
                    assert_eq!(*orbital_position, 0x1234);
                    assert!(*west_east_flag);
                }
                other => panic!("expected Orbital, got {other:?}"),
            }
        }
        other => panic!("expected PositionV2, got {other:?}"),
    }
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes, "byte-identical re-serialize");
}

#[test]
fn hand_built_cell_fragment_anchor() {
    // section_length = body_len(10) + 10 = 20 = 0x0014
    // Bit breakdown in body (one fragment, no centre, empty lists):
    //   [0:31]   cell_fragment_id(32)=0xAABBCCDD
    //   [32]     first_occurrence(1)=0
    //   [33]     last_occurrence(1)=1
    //   [34:37]  skip(4)
    //   [38:47]  delivery_system_ids_count(10)=0
    //   [48:53]  skip(6)
    //   [54:63]  new_delivery_systems_count(10)=0
    //   [64:69]  skip(6)
    //   [70:79]  obsolescent_delivery_systems_count(10)=0
    let bytes = crc_section(&[
        0x4D, 0xF0, 0x14, 0x04, 0x00, 0xCB, 0x00, 0x00, 0x00, 0xAA, 0xBB, 0xCC, 0xDD, 0x40, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 1);
    match &sat.body {
        SatBody::CellFragment(cf) => {
            assert_eq!(cf.fragments.len(), 1);
            let f = &cf.fragments[0];
            assert_eq!(f.cell_fragment_id, 0xAABBCCDD);
            assert!(!f.first_occurrence);
            assert!(f.last_occurrence);
            assert!(f.centre.is_none());
            assert!(f.delivery_system_ids.is_empty());
            assert!(f.new_delivery_systems.is_empty());
            assert!(f.obsolescent_delivery_systems.is_empty());
        }
        other => panic!("expected CellFragment, got {other:?}"),
    }
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes, "byte-identical re-serialize");
}

#[test]
fn hand_built_beamhopping_mode0_anchor() {
    // section_length = body_len(31) + 10 = 41 = 0x0029
    // Bit breakdown in body (one plan, Mode0, all times zero):
    //   [0:31]   plan_id(32)=0xDEADBEEF
    //   [32:35]  skip(4)
    //   [36:47]  plan_length(12)=25 → 0x019
    //   [48:53]  skip(6)
    //   [54:55]  plan_mode(2)=0
    //   [56:247] all zero (times, durations)
    let bytes = crc_section(&[
        0x4D, 0xF0, 0x29, 0x0C, 0x00, 0xCB, 0x00, 0x00, 0x00, 0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x19,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 3);
    match &sat.body {
        SatBody::BeamhoppingTimePlan(bhp) => {
            assert_eq!(bhp.plans.len(), 1);
            let p = &bhp.plans[0];
            assert_eq!(p.beamhopping_time_plan_id, 0xDEADBEEF);
            assert_eq!(p.time_plan_mode, TimePlanMode::DwellOnTime);
            assert_eq!(p.time_of_application_base, 0);
            assert_eq!(p.cycle_duration_base, 0);
            match &p.mode {
                BeamhoppingMode::Mode0 {
                    dwell_duration_base,
                    dwell_duration_ext,
                    on_time_base,
                    on_time_ext,
                    ..
                } => {
                    assert_eq!(*dwell_duration_base, 0);
                    assert_eq!(*dwell_duration_ext, 0);
                    assert_eq!(*on_time_base, 0);
                    assert_eq!(*on_time_ext, 0);
                }
                other => panic!("expected Mode0, got {other:?}"),
            }
        }
        other => panic!("expected BeamhoppingTimePlan, got {other:?}"),
    }
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes, "byte-identical re-serialize");
}

#[test]
fn hand_built_position_v3_anchor() {
    // section_length = body_len(8) + 10 = 18 = 0x0012
    // Bit breakdown in body (empty satellites):
    //   [0:3]   oem_version_major(4)=1
    //   [4:7]   oem_version_minor(4)=2        → byte 0 = 0x12
    //   [8:15]  creation_date_year(8)=26       → byte 1 = 0x1A
    //   [16:22] skip(7)
    //   [23:31] creation_date_day(9)=42        → byte 2 bit 0=0, byte 3 = 0x2A
    //   [32:63] creation_date_day_fraction(32)=0 → bytes 4-7
    let bytes = crc_section(&[
        0x4D, 0xF0, 0x12, 0x10, 0x00, 0xCB, 0x00, 0x00, 0x00, 0x12, 0x1A, 0x00, 0x2A, 0x00, 0x00,
        0x00, 0x00,
    ]);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.satellite_table_id, 4);
    match &sat.body {
        SatBody::PositionV3(v3) => {
            assert_eq!(v3.oem_version_major, 1);
            assert_eq!(v3.oem_version_minor, 2);
            assert_eq!(v3.creation_date_year, 26);
            assert_eq!(v3.creation_date_day, 42);
            assert_eq!(v3.creation_date_day_fraction, 0);
            assert!(v3.satellites.is_empty());
        }
        other => panic!("expected PositionV3, got {other:?}"),
    }
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes, "byte-identical re-serialize");
}

#[test]
fn parse_rejects_truncated_time_association_body() {
    let body = SatBody::TimeAssociation(TimeAssociationBody {
        association_type: AssociationType::UtcWithoutLeap,
        leap_info: None,
        ncr_base: 0,
        ncr_ext: 0,
        association_timestamp_seconds: 0,
        association_timestamp_nanoseconds: 0,
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        ncr_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(2, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    let mut buf = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut buf).unwrap();
    buf.truncate(HEADER_LEN + 4 + CRC_LEN);
    let sl = (buf.len() - SECTION_LENGTH_PREFIX) as u16;
    buf[1] = (buf[1] & 0xF0) | ((sl >> 8) as u8 & 0x0F);
    buf[2] = (sl & 0xFF) as u8;
    let crc_end = buf.len();
    let crc = broadcast_common::crc32_mpeg2::compute(&buf[..crc_end - CRC_LEN]);
    buf[crc_end - CRC_LEN..crc_end].copy_from_slice(&crc.to_be_bytes());
    assert!(matches!(
        &(SatSection::parse(&buf)),
        Err(crate::error::Error::BufferTooShort(..))
    ));
}

#[test]
fn sat_table_id_wire_to_name() {
    let stid = SatTableId::try_from(0u8).unwrap();
    assert_eq!(stid, SatTableId::PositionV2);
    let stid = SatTableId::try_from(2u8).unwrap();
    assert_eq!(stid, SatTableId::TimeAssociation);
    let stid = SatTableId::try_from(4u8).unwrap();
    assert_eq!(stid, SatTableId::PositionV3);
}

#[test]
fn association_type_wire_to_name() {
    assert_eq!(
        AssociationType::from_u8(0).name(),
        "UTC without leap second"
    );
    assert_eq!(AssociationType::from_u8(1).name(), "UTC with leap second");
}

#[test]
fn interpolation_type_wire_to_name() {
    assert_eq!(InterpolationType::from_u8(1).name(), "Linear");
    assert_eq!(InterpolationType::from_u8(2).name(), "Lagrange");
    assert_eq!(InterpolationType::from_u8(4).name(), "Hermite");
    assert_eq!(InterpolationType::from_u8(0).name(), "Reserved");
}

#[test]
fn time_plan_mode_full_range_round_trip() {
    for v in 0u8..=0x03 {
        let tpm = TimePlanMode::from_u8(v);
        assert_eq!(tpm.to_u8(), v, "TimePlanMode round-trip failed for {v}");
    }
}

#[test]
fn time_plan_mode_known_values() {
    assert_eq!(TimePlanMode::from_u8(0), TimePlanMode::DwellOnTime);
    assert_eq!(TimePlanMode::from_u8(1), TimePlanMode::Bitmap);
    assert_eq!(TimePlanMode::from_u8(2), TimePlanMode::GridRevisitSleep);
    assert_eq!(TimePlanMode::from_u8(3), TimePlanMode::Reserved(3));
    assert_eq!(TimePlanMode::DwellOnTime.name(), "dwell/on-time");
    assert_eq!(TimePlanMode::Bitmap.name(), "bitmap");
    assert_eq!(TimePlanMode::GridRevisitSleep.name(), "grid/revisit/sleep");
    assert_eq!(TimePlanMode::Reserved(3).name(), "reserved");
}

fn mode1_plan(id: u32, bit_map_size: u16) -> BeamhoppingPlan {
    BeamhoppingPlan {
        beamhopping_time_plan_id: id,
        time_plan_mode: TimePlanMode::Bitmap,
        time_of_application_base: 0,
        time_of_application_ext: 0,
        cycle_duration_base: 0,
        cycle_duration_ext: 0,
        mode: BeamhoppingMode::Mode1 {
            bit_map_size,
            current_slot: 0,
            slot_transmission_on: vec![true; bit_map_size as usize],
            reserved_zero_future_use_size: ReservedZero::from_bits(0),
            reserved_zero_future_use_slot: ReservedZero::from_bits(0),
        },
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        reserved_zero_future_use_mode: ReservedZero::from_bits(0),
        time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
        cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
    }
}

// ── Signed-field range guard (§5.2.11.3: 18-bit latitude, 19-bit longitude)

#[test]
fn write_i_rejects_out_of_range_values() {
    let mut w = BitWriter::new();
    assert!(matches!(
        w.write_i(18, 1 << 17),
        Err(Error::FieldOverflow(_))
    ));
    let mut w = BitWriter::new();
    assert!(matches!(
        w.write_i(18, -(1 << 17) - 1),
        Err(Error::FieldOverflow(_))
    ));
    let mut w = BitWriter::new();
    assert!(matches!(
        w.write_i(19, 1 << 18),
        Err(Error::FieldOverflow(_))
    ));
    let mut w = BitWriter::new();
    assert!(matches!(
        w.write_i(19, -(1 << 18) - 1),
        Err(Error::FieldOverflow(_))
    ));
}

#[test]
fn write_i_accepts_both_boundaries() {
    let mut w = BitWriter::new();
    w.write_i(18, (1 << 17) - 1).unwrap();
    w.write_i(18, -(1 << 17)).unwrap();
    w.write_i(19, (1 << 18) - 1).unwrap();
    w.write_i(19, -(1 << 18)).unwrap();
    assert_eq!(w.bits_written(), 18 + 18 + 19 + 19);
}

fn centre_fragment(lat: i32, lon: i32) -> CellFragment {
    CellFragment {
        cell_fragment_id: 1,
        first_occurrence: true,
        last_occurrence: false,
        centre: Some(CellCentre {
            centre_latitude: lat,
            centre_longitude: lon,
            max_distance: 0,
            reserved_zero_future_use_4: ReservedZero::from_bits(0),
            reserved_zero_future_use_5: ReservedZero::from_bits(0),
            reserved_zero_future_use_6: ReservedZero::from_bits(0),
        }),
        delivery_system_ids: Vec::new(),
        new_delivery_systems: Vec::new(),
        obsolescent_delivery_systems: Vec::new(),
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        reserved_zero_future_use_new: ReservedZero::from_bits(0),
        reserved_zero_future_use_obsolescent: ReservedZero::from_bits(0),
    }
}

#[test]
fn cell_centre_rejects_out_of_range_coordinates() {
    for frag in [centre_fragment(1 << 17, 0), centre_fragment(0, 1 << 18)] {
        let body = SatBody::CellFragment(CellFragmentBody {
            fragments: vec![frag],
        });
        let mut w = BitWriter::new();
        assert!(matches!(
            sat_body_write(&body, &mut w),
            Err(Error::FieldOverflow(_))
        ));
    }
}

#[test]
fn cell_centre_boundary_coordinates_round_trip() {
    let centre = centre_fragment((1 << 17) - 1, -(1 << 18));
    let body = SatBody::CellFragment(CellFragmentBody {
        fragments: vec![centre],
    });
    let bytes = build_sat(1, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    match &sat.body {
        SatBody::CellFragment(cf) => {
            let c = cf.fragments[0].centre.as_ref().unwrap();
            assert_eq!(c.centre_latitude, 131_071);
            assert_eq!(c.centre_longitude, -262_144);
        }
        other => panic!("expected CellFragment, got {other:?}"),
    }
    let mut again = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut again).unwrap();
    assert_eq!(again, bytes);
}

// ── Bit-level helper hygiene ─────────────────────────────────────────────

/// `write_zero` must clear its bits and advance the cursor: emitting into a
/// 0xFF buffer yields the same bytes as into a zeroed one.
#[test]
fn bit_writer_zero_runs_clear_a_dirty_buffer() {
    let bodies = [
        SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
            plans: vec![mode1_plan(1, 13), mode0_plan(2)],
        }),
        SatBody::PositionV3(PositionV3Body {
            oem_version_major: 1,
            oem_version_minor: 0,
            creation_date_year: 24,
            creation_date_day: 1,
            creation_date_day_fraction: 0,
            satellites: vec![PositionV3Satellite {
                satellite_id: 1,
                usable_start_time_flag: true,
                usable_stop_time_flag: true,
                ephemeris_accel_flag: true,
                covariance_flag: true,
                metadata: Some(PositionV3Metadata {
                    total_start_time_year: 1,
                    total_start_time_day: 2,
                    total_start_time_day_fraction: 3,
                    total_stop_time_year: 4,
                    total_stop_time_day: 5,
                    total_stop_time_day_fraction: 6,
                    interpolation_flag: true,
                    interpolation_type: InterpolationType::Linear,
                    interpolation_degree: 2,
                    usable_start_time: None,
                    usable_stop_time: None,
                    total_start_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                    total_stop_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                    reserved_zero_future_use: ReservedZero::from_bits(0),
                }),
                ephemeris_data: Vec::new(),
                covariance: None,
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }],
            creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
        }),
    ];
    for body in &bodies {
        let len = sat_body_serialized_len(body);
        let mut dirty = vec![0xFFu8; len];
        sat_body_write(body, &mut BitWriter::over(&mut dirty)).unwrap();
        let mut clean = vec![0x00u8; len];
        sat_body_write(body, &mut BitWriter::over(&mut clean)).unwrap();
        assert_eq!(dirty, clean);
    }
}

fn mode0_plan(id: u32) -> BeamhoppingPlan {
    BeamhoppingPlan {
        beamhopping_time_plan_id: id,
        time_plan_mode: TimePlanMode::DwellOnTime,
        time_of_application_base: 0,
        time_of_application_ext: 0,
        cycle_duration_base: 0,
        cycle_duration_ext: 0,
        mode: BeamhoppingMode::Mode0 {
            dwell_duration_base: 0,
            dwell_duration_ext: 0,
            on_time_base: 0,
            on_time_ext: 0,
            dwell_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
            on_time_reserved_zero_future_use: ReservedZero::from_bits(0),
        },
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        reserved_zero_future_use_mode: ReservedZero::from_bits(0),
        time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
        cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
    }
}

/// `seek_forward` consumes the reserved bytes of a reserved-mode plan only
/// when a following plan must be reached; a body of two reserved plans makes
/// a no-op seek re-read the reserved bytes as a plan.
#[test]
fn beamhopping_reserved_mode_seek_forward() {
    let plan = BeamhoppingPlan {
        beamhopping_time_plan_id: 0x33333333,
        time_plan_mode: TimePlanMode::Reserved(3),
        time_of_application_base: 0,
        time_of_application_ext: 0,
        cycle_duration_base: 0,
        cycle_duration_ext: 0,
        mode: BeamhoppingMode::Reserved(vec![0xFF; 8]),
        reserved_zero_future_use_4: ReservedZero::from_bits(0),
        reserved_zero_future_use_mode: ReservedZero::from_bits(0),
        time_of_application_reserved_zero_future_use: ReservedZero::from_bits(0),
        cycle_duration_reserved_zero_future_use: ReservedZero::from_bits(0),
    };
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody {
        plans: vec![plan.clone(), mode0_plan(0x44)],
    });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.body, body);
    let mut again = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut again).unwrap();
    assert_eq!(again, bytes);
}

// ── Empty bodies for the loop-shaped layouts ─────────────────────────────

#[test]
fn parse_empty_position_v2_body() {
    let body = SatBody::PositionV2(PositionV2Body {
        satellites: Vec::new(),
    });
    let bytes = build_sat(0, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.body, body);
    let mut again = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut again).unwrap();
    assert_eq!(again, bytes);
}

#[test]
fn parse_empty_cell_fragment_body() {
    let body = SatBody::CellFragment(CellFragmentBody {
        fragments: Vec::new(),
    });
    let bytes = build_sat(1, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.body, body);
    let mut again = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut again).unwrap();
    assert_eq!(again, bytes);
}

#[test]
fn parse_empty_beamhopping_body() {
    let body = SatBody::BeamhoppingTimePlan(BeamhoppingTimePlanBody { plans: Vec::new() });
    let bytes = build_sat(3, 0, &body);
    let sat = SatSection::parse(&bytes).unwrap();
    assert_eq!(sat.body, body);
    let mut again = vec![0u8; sat.serialized_len()];
    sat.serialize_into(&mut again).unwrap();
    assert_eq!(again, bytes);
}

// ── Oversize fallback in sat_body_serialized_len ─────────────────────────

fn ephemeris_entry() -> EphemerisData {
    EphemerisData {
        epoch_year: 0,
        epoch_day: 0,
        epoch_day_fraction: 0,
        ephemeris_x: 0,
        ephemeris_y: 0,
        ephemeris_z: 0,
        ephemeris_x_dot: 0,
        ephemeris_y_dot: 0,
        ephemeris_z_dot: 0,
        acceleration: None,
        reserved_zero_future_use: ReservedZero::from_bits(0),
    }
}

fn oversize_v3(entries: usize) -> SatSection {
    SatSection::new(
        4,
        true,
        0,
        crate::tables::SectionVersion::new(0, true, 0, 0),
        SatBody::PositionV3(PositionV3Body {
            oem_version_major: 1,
            oem_version_minor: 0,
            creation_date_year: 24,
            creation_date_day: 1,
            creation_date_day_fraction: 0,
            satellites: vec![PositionV3Satellite {
                satellite_id: 1,
                usable_start_time_flag: false,
                usable_stop_time_flag: false,
                ephemeris_accel_flag: false,
                covariance_flag: false,
                metadata: None,
                ephemeris_data: vec![ephemeris_entry(); entries],
                covariance: None,
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }],
            creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
        }),
    )
}

#[test]
fn serialized_len_grows_the_heap_buffer_for_an_oversized_body() {
    // Each ephemeris entry is 31 bytes; 2 258 entries is ~70 000 bytes.
    let sat = oversize_v3(2_258);
    let len = sat.serialized_len();
    assert!(len > 70_000, "got {len}");
    let mut buf = vec![0u8; len];
    assert!(matches!(
        sat.serialize_into(&mut buf),
        Err(Error::SectionLengthOverflow { .. })
    ));
}

#[test]
fn serialized_len_is_the_encoded_length_and_an_overlong_body_is_rejected() {
    let sat = oversize_v3(40_000);
    let mut growable = BitWriter::new();
    sat_body_write(&sat.body, &mut growable).unwrap();
    let encoded = growable.into_vec().len();
    assert_eq!(
        sat.serialized_len(),
        HEADER_LEN + encoded + super::super::CRC_LEN
    );
    let mut buf = vec![0u8; sat.serialized_len()];
    assert!(matches!(
        sat.serialize_into(&mut buf),
        Err(Error::SectionLengthOverflow { .. })
    ));
}

/// Each reserved run is width-limited by its type, so a wider value is
/// unrepresentable and cannot spill into the adjacent syntax bits.
#[test]
fn reserved_zero_runs_cannot_hold_more_than_their_width() {
    let frag = CellFragment {
        cell_fragment_id: 0,
        first_occurrence: false,
        last_occurrence: false,
        centre: None,
        delivery_system_ids: vec![],
        new_delivery_systems: vec![],
        obsolescent_delivery_systems: vec![],
        reserved_zero_future_use_4: ReservedZero::from_bits(0xFF),
        reserved_zero_future_use_new: ReservedZero::from_bits(0xFF),
        reserved_zero_future_use_obsolescent: ReservedZero::from_bits(0xFF),
    };
    assert_eq!(frag.reserved_zero_future_use_4.get(), 0x0F);
    assert_eq!(frag.reserved_zero_future_use_new.get(), 0x3F);
    assert_eq!(frag.reserved_zero_future_use_obsolescent.get(), 0x3F);
}

#[test]
fn position_v3_shortfall_labels() {
    let body = SatBody::PositionV3(PositionV3Body {
        oem_version_major: 2,
        oem_version_minor: 1,
        creation_date_year: 26,
        creation_date_day: 42,
        creation_date_day_fraction: 0,
        satellites: vec![PositionV3Satellite {
            satellite_id: 0xABCDEF,
            usable_start_time_flag: true,
            usable_stop_time_flag: true,
            ephemeris_accel_flag: true,
            covariance_flag: true,
            metadata: Some(PositionV3Metadata {
                total_start_time_year: 26,
                total_start_time_day: 1,
                total_start_time_day_fraction: 0,
                total_stop_time_year: 27,
                total_stop_time_day: 100,
                total_stop_time_day_fraction: 0,
                interpolation_flag: true,
                interpolation_type: InterpolationType::Linear,
                interpolation_degree: 2,
                usable_start_time: Some(UsableTime {
                    year: 26,
                    day: 10,
                    day_fraction: 0,
                    reserved_zero_future_use: ReservedZero::from_bits(0),
                }),
                usable_stop_time: Some(UsableTime {
                    year: 26,
                    day: 11,
                    day_fraction: 0,
                    reserved_zero_future_use: ReservedZero::from_bits(0),
                }),
                total_start_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                total_stop_time_reserved_zero_future_use: ReservedZero::from_bits(0),
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }),
            ephemeris_data: vec![EphemerisData {
                epoch_year: 26,
                epoch_day: 1,
                epoch_day_fraction: 0,
                ephemeris_x: 1,
                ephemeris_y: 2,
                ephemeris_z: 3,
                ephemeris_x_dot: 4,
                ephemeris_y_dot: 5,
                ephemeris_z_dot: 6,
                acceleration: Some(EphemerisAccel {
                    ephemeris_x_ddot: 7,
                    ephemeris_y_ddot: 8,
                    ephemeris_z_ddot: 9,
                }),
                reserved_zero_future_use: ReservedZero::from_bits(0),
            }],
            covariance: Some(CovarianceData {
                covariance_epoch_year: 26,
                covariance_epoch_day: 1,
                covariance_epoch_day_fraction: 0,
                covariance_elements: [0; COVARIANCE_ELEMENTS],
                covariance_epoch_reserved_zero_future_use: ReservedZero::from_bits(0),
            }),
            reserved_zero_future_use: ReservedZero::from_bits(0),
        }],
        creation_date_reserved_zero_future_use: ReservedZero::from_bits(0),
    });
    let bytes = build_sat(4, 0, &body);
    let body_bytes = &bytes[HEADER_LEN..bytes.len() - CRC_LEN];
    let mut labels = alloc::collections::BTreeSet::new();
    for end in 0..body_bytes.len() {
        let mut reader = BitReader::new(&body_bytes[..end], "test");
        if let Err(Error::BufferTooShort(short)) = sat_parse_position_v3(&mut reader) {
            if short.what != "test" {
                labels.insert(short.what);
            }
        }
    }
    assert_eq!(
        labels.into_iter().collect::<alloc::vec::Vec<_>>(),
        alloc::vec![
            "SatSection PositionV3 body header",
            "SatSection PositionV3 covariance",
            "SatSection PositionV3 ephemeris_data entry",
            "SatSection PositionV3 metadata",
            "SatSection PositionV3 usable_start_time",
            "SatSection PositionV3 usable_stop_time",
        ]
    );
}
