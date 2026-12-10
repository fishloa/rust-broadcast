use super::*;

    use broadcast_core::Serialize;

    // -----------------------------------------------------------------------
    // prft
    // -----------------------------------------------------------------------

    #[test]
    fn prft_round_trip_v0() {
        let b = ProducerReferenceTimeBox {
            version: 0,
            flags: 0,
            reference_track_id: TrackId::new(1),
            ntp_timestamp: 0x1234_5678_9abc_def0,
            media_time: 0x0000_0000_0000_1234,
        };
        let bytes = b.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), 8 + 4 + 4 + 8 + 4);
        let parsed = ProducerReferenceTimeBox::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
    }

    #[test]
    fn prft_round_trip_v1() {
        let b = ProducerReferenceTimeBox {
            version: 1,
            flags: 0x000018,
            reference_track_id: TrackId::new(1),
            ntp_timestamp: 0xedefe3e3_a7ae147a,
            media_time: 0x0000_0000_0000_1c20,
        };
        let bytes = b.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), 8 + 4 + 4 + 8 + 8);
        let parsed = ProducerReferenceTimeBox::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
    }

    /// Every `prft` field with a non-zero upper byte in both versions, and the
    /// exact byte count `serialize_into` reports (ISO/IEC 14496-12:2026
    /// §8.14.5.2). Truncating anywhere must be a reported shortfall.
    #[test]
    fn prft_fields_and_lengths_are_pinned_in_both_versions() {
        for (version, media_time, len) in [
            (0u8, 0x3132_3334u64, 28usize),
            (1, 0x4142_4344_4546_4748, 32),
        ] {
            let b = ProducerReferenceTimeBox {
                version,
                flags: 0x01_0203,
                reference_track_id: TrackId::new(0x1112_1314),
                ntp_timestamp: 0x2122_2324_2526_2728,
                media_time,
            };
            assert_eq!(b.serialized_len(), len, "v{version} serialized_len");
            let mut buf = alloc::vec![0u8; b.serialized_len()];
            let n = b.serialize_into(&mut buf).unwrap();
            assert_eq!(n, len, "v{version} serialize_into return value");

            let parsed = ProducerReferenceTimeBox::parse(&buf).unwrap();
            assert_eq!(parsed.version, version);
            assert_eq!(parsed.flags, 0x01_0203);
            assert_eq!(parsed.reference_track_id, TrackId::new(0x1112_1314));
            assert_eq!(parsed.ntp_timestamp, 0x2122_2324_2526_2728);
            assert_eq!(parsed.media_time, media_time);

            for cut in 0..buf.len() {
                match ProducerReferenceTimeBox::parse(&buf[..cut]) {
                    Err(Error::BufferTooShort(_)) => {}
                    Err(other) => {
                        panic!("v{version} {cut}-byte prft: expected BufferTooShort, got {other:?}")
                    }
                    Ok(_) => panic!("v{version} {cut}-byte prft parsed"),
                }
            }
            for cut in 0..buf.len() - 8 {
                match ProducerReferenceTimeBox::parse_body(&buf[8..8 + cut]) {
                    Err(Error::BufferTooShort(_)) => {}
                    Err(other) => panic!(
                        "v{version} {cut}-byte prft body: expected BufferTooShort, got {other:?}"
                    ),
                    Ok(_) => panic!("v{version} {cut}-byte prft body parsed"),
                }
            }
            match ProducerReferenceTimeBox::parse(&buf[..27]) {
                Err(Error::BufferTooShort(b)) => {
                    assert_eq!(
                        (b.need, b.have, b.what),
                        (28, 27, "prft box"),
                        "v{version} box-level minimum"
                    );
                }
                other => panic!("v{version}: expected BufferTooShort, got {other:?}"),
            }
        }
    }

    // -----------------------------------------------------------------------
    // sgpd
    // -----------------------------------------------------------------------

    /// `sgpd` version 2 keeps `default_length` and adds
    /// `default_group_description_index` (ISO/IEC 14496-12:2026 §8.9.3.2).
    #[test]
    fn sgpd_v2_round_trips_with_the_group_index() {
        let b = SampleGroupDescriptionBox {
            version: 2,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            default_length: 2,
            default_group_description_index: Some(3),
            entries: alloc::vec![SgpdEntry::Roll { roll_distance: -1 }],
        };
        let bytes = b.try_to_bytes().unwrap();
        // 8 header + 4 FullBox + 4 grouping_type + 4 default_length + 4 index
        // + 4 entry_count + 2 roll_distance (default_length 2).
        assert_eq!(bytes.len(), 30, "v2 carries default_length and the index");
        let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
        assert_eq!(parsed.version, 2);
        assert_eq!(parsed.default_group_description_index, Some(3));
        assert_eq!(parsed.entries, b.entries);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes, "v2 round-trip");
    }

    /// ISO/IEC 14496-12:2026 §8.9.3.2: `default_length` is present for every
    /// version >= 1 and `default_group_description_index` is *additionally*
    /// present for version >= 2, so a version 2 or 3 body carries both before
    /// `entry_count`.
    fn sgpd_v2_plus_body(version: u8) -> [u8; 30] {
        [
            0, 0, 0, 30, b's', b'g', b'p', b'd', version, 0, 0, 0, b'r', b'o', b'l', b'l', 0, 0, 0,
            2, 0, 0, 0, 1, 0, 0, 0, 1, 0xFF, 0xFF,
        ]
    }

    #[test]
    fn sgpd_v2_and_v3_carry_default_length_and_group_index() {
        for version in [2u8, 3] {
            let bytes = sgpd_v2_plus_body(version);
            let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
            assert_eq!(parsed.default_length, 2, "v{version} default_length");
            assert_eq!(parsed.default_group_description_index, Some(1));
            assert_eq!(
                parsed.entries,
                alloc::vec![SgpdEntry::Roll { roll_distance: -1 }]
            );
            assert_eq!(parsed.is_essential(), version == SGPD_VERSION_ESSENTIAL);
            assert_eq!(
                parsed.try_to_bytes().unwrap(),
                bytes,
                "v{version} round trip"
            );
        }
    }

    #[test]
    fn sgpd_v2_per_entry_description_length_when_default_length_is_zero() {
        let bytes: [u8; 39] = [
            0, 0, 0, 39, b's', b'g', b'p', b'd', 2, 0, 0, 0, b'x', b'y', b'z', b'w', 0, 0, 0, 0, 0,
            0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0xAA, 0, 0, 0, 2, 0xBB, 0xCC,
        ];
        let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
        assert_eq!(parsed.default_group_description_index, Some(2));
        assert_eq!(
            parsed.entries,
            alloc::vec![
                SgpdEntry::Unknown(alloc::vec![0xAA]),
                SgpdEntry::Unknown(alloc::vec![0xBB, 0xCC])
            ]
        );
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// A v2 box whose index field is absent from the struct cannot be written:
    /// guessing a value would mislabel the box's own syntax.
    #[test]
    fn sgpd_v2_without_the_group_index_errors() {
        let b = SampleGroupDescriptionBox {
            version: 2,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            default_length: 0,
            default_group_description_index: None,
            entries: alloc::vec![SgpdEntry::Roll { roll_distance: -1 }],
        };
        let err = b.try_to_bytes().unwrap_err();
        assert!(
            matches!(err, Error::InvalidInput(_)),
            "expected InvalidInput, got {err:?}"
        );
    }

    /// A `roll` description is exactly 2 bytes (§10.1.2). A box whose v1
    /// `default_length` is larger carries something this crate does not model
    /// after the distance; keeping only the first 2 bytes re-serialized the
    /// entry 2 bytes wide and shrank the whole entry list (audit r05-W15).
    #[test]
    fn sgpd_roll_wider_than_two_bytes_stays_opaque_and_round_trips() {
        // v1, default_length = 4, one 4-byte `roll` description.
        let body: &[u8] = &[
            1, 0, 0, 0, // version 1, flags 0
            b'r', b'o', b'l', b'l', // grouping_type
            0, 0, 0, 4, // default_length = 4
            0, 0, 0, 1, // entry_count = 1
            0xFF, 0xFE, 0xAB, 0xCD, // a 4-byte description
        ];
        let parsed = SampleGroupDescriptionBox::parse_body(body).unwrap();
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(
            parsed.entries[0],
            SgpdEntry::Unknown(alloc::vec![0xFF, 0xFE, 0xAB, 0xCD]),
            "a roll entry wider than 2 bytes must stay opaque, not be narrowed"
        );
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        assert_eq!(&out[8..n], body, "the wider entry must round-trip");
    }

    #[test]
    fn sgpd_round_trip_roll_v1() {
        let b = SampleGroupDescriptionBox {
            version: 1,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            default_length: 2,
            default_group_description_index: None,
            entries: vec![SgpdEntry::Roll { roll_distance: -1 }],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0], SgpdEntry::Roll { roll_distance: -1 });
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn sgpd_round_trip_prol_v1() {
        let b = SampleGroupDescriptionBox {
            version: 1,
            flags: 0,
            grouping_type: GROUPING_TYPE_PROL,
            default_length: 2,
            default_group_description_index: None,
            entries: vec![SgpdEntry::Prol { roll_distance: 80 }],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0], SgpdEntry::Prol { roll_distance: 80 });
        assert_eq!(parsed.entries[0].pre_roll_samples(), Some(80));
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn only_a_pre_roll_statement_reports_a_pre_roll() {
        assert_eq!(
            SgpdEntry::Roll { roll_distance: -4 }.pre_roll_samples(),
            Some(4)
        );
        assert_eq!(
            SgpdEntry::Prol { roll_distance: 80 }.pre_roll_samples(),
            Some(80)
        );
        assert_eq!(
            SgpdEntry::Roll { roll_distance: 4 }.pre_roll_samples(),
            None,
            "a positive roll distance is post-roll, not a pre-roll requirement"
        );
        assert_eq!(
            SgpdEntry::Prol { roll_distance: -1 }.pre_roll_samples(),
            None
        );
    }

    #[test]
    fn sgpd_round_trip_two_roll_entries() {
        let b = SampleGroupDescriptionBox {
            version: 1,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            default_length: 2,
            default_group_description_index: None,
            entries: vec![
                SgpdEntry::Roll { roll_distance: -4 },
                SgpdEntry::Roll { roll_distance: -1 },
            ],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// A version-1 `sgpd` may declare zero entries (§8.9.3.2); the
    /// `default_length` field is still present and is written as 0.
    #[test]
    fn sgpd_v1_empty_writes_default_length_zero() {
        let b = SampleGroupDescriptionBox {
            version: 1,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            default_length: 0,
            default_group_description_index: None,
            entries: alloc::vec![],
        };
        let bytes = b.try_to_bytes().unwrap();
        assert_eq!(
            bytes,
            [
                0, 0, 0, 24, b's', b'g', b'p', b'd', 1, 0, 0, 0, b'r', b'o', b'l', b'l', 0, 0, 0,
                0, 0, 0, 0, 0
            ]
        );
        assert_eq!(b.serialized_len(), 24);
        let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
        assert!(parsed.entries.is_empty(), "entry_count is zero");
        assert_eq!(parsed.default_length, 0);
    }

    /// Version 0 has no per-entry `description_length` (§8.9.3.2), so entries
    /// of different widths are written back to back with no 4-byte prefixes.
    #[test]
    fn sgpd_v0_non_uniform_entries_have_no_length_prefixes() {
        let b = SampleGroupDescriptionBox {
            version: 0,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            default_length: 0,
            default_group_description_index: None,
            entries: alloc::vec![
                SgpdEntry::Roll { roll_distance: -1 },
                SgpdEntry::Unknown(alloc::vec![1, 2, 3]),
            ],
        };
        let bytes = b.try_to_bytes().unwrap();
        assert_eq!(
            bytes,
            [
                0, 0, 0, 25, b's', b'g', b'p', b'd', 0, 0, 0, 0, b'r', b'o', b'l', b'l', 0, 0, 0,
                2, 0xFF, 0xFF, 1, 2, 3
            ]
        );
        assert_eq!(b.serialized_len(), 25);
        let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0], SgpdEntry::Roll { roll_distance: -1 });
    }

    /// Version 1 with `default_length == 0`: every entry is preceded by its own
    /// `description_length` (§8.9.3.2). Values here have non-zero upper bytes so
    /// a read from the wrong byte inside the u32 changes the answer.
    fn sgpd_v1_variable_body() -> &'static [u8] {
        &[
            1, 0, 0, 0, // version 1, flags 0
            b'r', b'o', b'l', b'l', // grouping_type
            0, 0, 0, 0, // default_length = 0 (per-entry lengths)
            0, 0, 0, 2, // entry_count = 2
            0, 0, 0, 2, 0xFF, 0xFE, // entry 0: length 2, roll_distance -2
            0, 0, 0, 3, 0x01, 0x02, 0x03, // entry 1: length 3, opaque
        ]
    }

    #[test]
    fn sgpd_v1_zero_default_length_reads_each_entry_length() {
        let body = sgpd_v1_variable_body();
        let parsed = SampleGroupDescriptionBox::parse_body(body).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.default_length, 0);
        assert_eq!(parsed.default_group_description_index, None);
        assert_eq!(
            parsed.entries,
            alloc::vec![
                SgpdEntry::Roll { roll_distance: -2 },
                SgpdEntry::Unknown(alloc::vec![0x01, 0x02, 0x03]),
            ]
        );
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        assert_eq!(&out[8..n], body, "byte-exact round trip");
    }

    #[test]
    fn sgpd_v2_group_index_keeps_every_non_zero_byte() {
        let body: &[u8] = &[
            2, 0, 0, 0, // version 2, flags 0
            b'r', b'o', b'l', b'l', // grouping_type
            0, 0, 0, 2, // default_length = 2
            0x01, 0x02, 0x03, 0x04, // default_group_description_index
            0, 0, 0, 1, // entry_count = 1
            0xFF, 0xFF, // roll_distance -1
        ];
        let parsed = SampleGroupDescriptionBox::parse_body(body).unwrap();
        assert_eq!(parsed.default_length, 2);
        assert_eq!(parsed.default_group_description_index, Some(0x0102_0304));
        assert_eq!(
            parsed.entries,
            alloc::vec![SgpdEntry::Roll { roll_distance: -1 }]
        );
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        assert_eq!(&out[8..n], body, "byte-exact round trip");
    }

    /// A `default_length` above 255: its second byte is what a shifted read
    /// loses, and 65536 is small enough to build the one entry it declares.
    #[test]
    fn sgpd_v1_default_length_above_255_parses_its_entry() {
        let mut body = alloc::vec![
            1, 0, 0, 0, // version 1, flags 0
            b'r', b'o', b'l', b'l', // grouping_type
            0x00, 0x01, 0x00, 0x00, // default_length = 65536
            0, 0, 0, 1, // entry_count = 1
        ];
        body.extend(core::iter::repeat_n(0xABu8, 0x0001_0000));
        let parsed = SampleGroupDescriptionBox::parse_body(&body).unwrap();
        assert_eq!(parsed.default_length, 0x0001_0000);
        assert_eq!(parsed.entries.len(), 1);
        let SgpdEntry::Unknown(ref entry) = parsed.entries[0] else {
            panic!("a roll entry wider than 2 bytes stays opaque");
        };
        assert_eq!(entry.len(), 0x0001_0000);
        assert_eq!(entry[0], 0xAB);
        assert_eq!(entry[0xFFFF], 0xAB);
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        assert_eq!(&out[8..n], body, "byte-exact round trip");
    }

    fn assert_sgpd_prefixes_are_buffer_too_short(body: &[u8]) {
        for cut in 0..body.len() {
            match SampleGroupDescriptionBox::parse_body(&body[..cut]) {
                Err(Error::BufferTooShort(_)) => {}
                Err(other) => {
                    panic!("{cut}-byte sgpd body: expected BufferTooShort, got {other:?}")
                }
                Ok(parsed) => panic!(
                    "{cut}-byte sgpd body of {} parsed to {} entries",
                    body.len(),
                    parsed.entries.len()
                ),
            }
        }
        SampleGroupDescriptionBox::parse_body(body).expect("the whole body parses");
    }

    #[test]
    fn sgpd_truncations_are_buffer_too_short_with_the_exact_shortfall() {
        assert_sgpd_prefixes_are_buffer_too_short(&[
            0, 0, 0, 0, b'r', b'o', b'l', b'l', 0, 0, 0, 2, 0xFF, 0xFF, 0x00, 0x02,
        ]);
        assert_sgpd_prefixes_are_buffer_too_short(sgpd_v1_variable_body());
        assert_sgpd_prefixes_are_buffer_too_short(&[
            1, 0, 0, 0, b'r', b'o', b'l', b'l', 0, 0, 0, 2, 0, 0, 0, 2, 0xFF, 0xFF, 0x00, 0x02,
        ]);
        assert_sgpd_prefixes_are_buffer_too_short(&[
            2, 0, 0, 0, b'r', b'o', b'l', b'l', 0, 0, 0, 2, 0x01, 0x02, 0x03, 0x04, 0, 0, 0, 1,
            0xFF, 0xFF,
        ]);

        match SampleGroupDescriptionBox::parse(&[0u8; 12]) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!((b.need, b.have, b.what), (16, 12, "sgpd box"));
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
        match SampleGroupDescriptionBox::parse_body(&[0u8; 4]) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!((b.need, b.have, b.what), (12, 4, "sgpd body"));
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
        match SampleGroupDescriptionBox::parse_body(&[0u8; 9]) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!((b.need, b.have, b.what), (12, 9, "sgpd body"));
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
        let mut v1 = alloc::vec![1u8, 0, 0, 0];
        v1.extend_from_slice(b"roll");
        match SampleGroupDescriptionBox::parse_body(&v1) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!((b.need, b.have, b.what), (12, 8, "sgpd body"));
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
        let mut v2 = alloc::vec![2u8, 0, 0, 0];
        v2.extend_from_slice(b"roll");
        v2.extend_from_slice(&[0, 0, 0, 2]);
        v2.extend_from_slice(&[0x01, 0x02, 0x03]);
        match SampleGroupDescriptionBox::parse_body(&v2) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(
                    (b.need, b.have, b.what),
                    (16, 15, "sgpd default_group_description_index")
                );
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
        let mut two_entries = alloc::vec![1u8, 0, 0, 0];
        two_entries.extend_from_slice(b"roll");
        two_entries.extend_from_slice(&[0, 0, 0, 0]);
        two_entries.extend_from_slice(&[0, 0, 0, 2]);
        two_entries.extend_from_slice(&[0, 0, 0, 100]);
        two_entries.extend(core::iter::repeat_n(0xABu8, 100));
        two_entries.extend_from_slice(&[0xAA, 0xBB]);
        match SampleGroupDescriptionBox::parse_body(&two_entries) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(
                    (b.need, b.have, b.what),
                    (124, 122, "sgpd description_length")
                );
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
    }

