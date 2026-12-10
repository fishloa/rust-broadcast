use super::*;

    #[test]
    fn sgpd_hostile_entry_count_is_rejected_with_the_exact_need() {
        let mut v0_roll = alloc::vec![0u8, 0, 0, 0];
        v0_roll.extend_from_slice(b"roll");
        v0_roll.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        match SampleGroupDescriptionBox::parse_body(&v0_roll) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(
                    (b.need, b.have, b.what),
                    (4_294_967_306, 12, "sgpd entries")
                );
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }

        let mut v1_variable = alloc::vec![1u8, 0, 0, 0];
        v1_variable.extend_from_slice(b"roll");
        v1_variable.extend_from_slice(&[0, 0, 0, 0]);
        v1_variable.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        match SampleGroupDescriptionBox::parse_body(&v1_variable) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(
                    (b.need, b.have, b.what),
                    (8_589_934_604, 16, "sgpd entries")
                );
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }

        let mut v1_fixed = alloc::vec![1u8, 0, 0, 0];
        v1_fixed.extend_from_slice(b"roll");
        v1_fixed.extend_from_slice(&[0, 0, 0, 8]);
        v1_fixed.extend_from_slice(&[0, 0, 0, 3]);
        v1_fixed.extend(core::iter::repeat_n(0xABu8, 20));
        match SampleGroupDescriptionBox::parse_body(&v1_fixed) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!((b.need, b.have, b.what), (40, 36, "sgpd entries"));
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }

        let mut hostile_len = alloc::vec![1u8, 0, 0, 0];
        hostile_len.extend_from_slice(b"roll");
        hostile_len.extend_from_slice(&[0, 0, 0, 0]);
        hostile_len.extend_from_slice(&[0, 0, 0, 1]);
        hostile_len.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        match SampleGroupDescriptionBox::parse_body(&hostile_len) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!(
                    (b.need, b.have, b.what),
                    (2_147_483_667, 20, "sgpd entry body")
                );
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }

        let mut v0_unknown = alloc::vec![0u8, 0, 0, 0];
        v0_unknown.extend_from_slice(b"abcd");
        v0_unknown.extend_from_slice(&[0, 0, 0, 2]);
        v0_unknown.push(0xAB);
        match SampleGroupDescriptionBox::parse_body(&v0_unknown) {
            Err(Error::BufferTooShort(b)) => {
                assert_eq!((b.need, b.have, b.what), (14, 13, "sgpd entries"));
            }
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------
    // sbgp
    // -----------------------------------------------------------------------

    #[test]
    fn sbgp_round_trip_v0() {
        let b = SampleToGroupBox {
            version: 0,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            grouping_type_parameter: None,
            entries: vec![
                SbgpEntry {
                    sample_count: 1,
                    group_description_index: 1,
                },
                SbgpEntry {
                    sample_count: 10,
                    group_description_index: 0,
                },
            ],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SampleToGroupBox::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
    }

    #[test]
    fn sbgp_round_trip_v1() {
        let b = SampleToGroupBox {
            version: 1,
            flags: 0,
            grouping_type: GROUPING_TYPE_ROLL,
            grouping_type_parameter: Some(0xDEAD_BEEF),
            entries: vec![SbgpEntry {
                sample_count: 5,
                group_description_index: 1,
            }],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SampleToGroupBox::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
    }

    // -----------------------------------------------------------------------
    // subs
    // -----------------------------------------------------------------------

    #[test]
    fn subs_round_trip_v0() {
        let b = SubSampleInformationBox {
            version: 0,
            flags: 0,
            entries: vec![SubsEntry {
                sample_delta: 1,
                subsamples: vec![
                    SubSampleDescriptor {
                        subsample_size: 100,
                        subsample_priority: 255,
                        discardable: 0,
                        codec_specific_parameters: 0,
                    },
                    SubSampleDescriptor {
                        subsample_size: 200,
                        subsample_priority: 128,
                        discardable: 1,
                        codec_specific_parameters: 0,
                    },
                ],
            }],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SubSampleInformationBox::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn subs_round_trip_v1() {
        let b = SubSampleInformationBox {
            version: 1,
            flags: 0,
            entries: vec![SubsEntry {
                sample_delta: 5,
                subsamples: vec![SubSampleDescriptor {
                    subsample_size: 0x0001_2345,
                    subsample_priority: 200,
                    discardable: 0,
                    codec_specific_parameters: 0xABCD_EF01,
                }],
            }],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SubSampleInformationBox::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn subs_empty_round_trip() {
        let b = SubSampleInformationBox {
            version: 0,
            flags: 0,
            entries: vec![],
        };
        let bytes = b.try_to_bytes().unwrap();
        let parsed = SubSampleInformationBox::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
    }

    /// A `subs` version 2 box (ISO/IEC 14496-12:2026 §8.7.7.2): one entry
    /// (`sample_delta` 256) with one explicit 100-byte sub-sample whose
    /// priority and 4-byte `codec_specific_parameters` are present.
    const SUBS_V2_EXPLICIT: [u8; 31] = [
        0, 0, 0, 31, b's', b'u', b'b', b's', 2, 0, 0, 0, 0, 0, 0, 1, 0xC0, 0, 0, 1, 0, 0, 1, 0,
        100, 0x7C, 0x80, 0xAA, 0xBB, 0xCC, 0xDD,
    ];

    #[test]
    fn subs_v2_is_not_misparsed_as_v0() {
        assert!(
            SubSampleInformationBox::parse(&SUBS_V2_EXPLICIT).is_err(),
            "a version 2 subs must not be read with the version 0 layout"
        );
    }

    #[test]
    fn subs_v2_explicit_round_trips() {
        let parsed = SubSampleInformationBoxV2::parse(&SUBS_V2_EXPLICIT).unwrap();
        assert!(parsed.is_size_16_bits && parsed.is_short_ref);
        assert_eq!(parsed.entries[0].sample_delta, 256);
        assert_eq!(
            parsed.entries[0].subsamples,
            alloc::vec![SubsV2Subsample {
                subsample_size: 100,
                source: SubsV2Source::Explicit(SubsampleProperties {
                    discardable: true,
                    subsample_priority: Some(0x80),
                    codec_specific_parameters: Some(CodecSpecificParameters {
                        len: 4,
                        value: 0xAABB_CCDD
                    }),
                    reserved: 0,
                }),
            }]
        );
        assert_eq!(parsed.try_to_bytes().unwrap(), SUBS_V2_EXPLICIT);
    }

    #[test]
    fn subs_v2_reference_forms_round_trip() {
        // 32-bit sizes, 15-bit references, a sample with two sub-samples
        // (one reference, one explicit with a 1-byte csp and no priority),
        // then a 16-bit-size / 7-bit-reference box.
        let wide = SubSampleInformationBoxV2 {
            flags: 5,
            is_size_16_bits: false,
            is_short_ref: false,
            reserved: 0,
            entries: alloc::vec![SubsV2Entry {
                sample_delta: 3,
                subsamples: alloc::vec![
                    SubsV2Subsample {
                        subsample_size: 0x0001_0000,
                        source: SubsV2Source::Reference {
                            reference_idx: 0x7ABC
                        },
                    },
                    SubsV2Subsample {
                        subsample_size: 7,
                        source: SubsV2Source::Explicit(SubsampleProperties {
                            discardable: false,
                            subsample_priority: None,
                            codec_specific_parameters: Some(CodecSpecificParameters {
                                len: 1,
                                value: 0x42
                            }),
                            reserved: 0,
                        }),
                    },
                ],
            }],
        };
        let bytes = wide.try_to_bytes().unwrap();
        assert_eq!(SubSampleInformationBoxV2::parse(&bytes).unwrap(), wide);
        let mut narrow = wide.clone();
        narrow.is_size_16_bits = true;
        narrow.is_short_ref = true;
        narrow.entries[0].subsamples[0].subsample_size = 9;
        narrow.entries[0].subsamples[0].source = SubsV2Source::Reference { reference_idx: 127 };
        let bytes = narrow.try_to_bytes().unwrap();
        assert_eq!(SubSampleInformationBoxV2::parse(&bytes).unwrap(), narrow);
    }

    #[test]
    fn subs_v2_out_of_range_fields_error() {
        let mut b = SubSampleInformationBoxV2::parse(&SUBS_V2_EXPLICIT).unwrap();
        b.entries[0].subsamples[0].subsample_size = 0x1_0000;
        assert!(b.try_to_bytes().is_err(), "size exceeds 16 bits");
        b.entries[0].subsamples[0].source = SubsV2Source::Reference { reference_idx: 128 };
        b.entries[0].subsamples[0].subsample_size = 1;
        assert!(b.try_to_bytes().is_err(), "reference_idx exceeds 7 bits");
    }

    #[test]
    fn ssrt_round_trips_short_and_long_counts() {
        let entries = alloc::vec![
            SubsampleProperties {
                discardable: true,
                subsample_priority: Some(9),
                codec_specific_parameters: None,
                reserved: 0,
            },
            SubsampleProperties {
                discardable: false,
                subsample_priority: None,
                codec_specific_parameters: Some(CodecSpecificParameters {
                    len: 3,
                    value: 0x0012_3456
                }),
                reserved: 0,
            },
        ];
        for is_short_ref in [true, false] {
            let b = SubSampleReferenceTableBox {
                version: 0,
                flags: 1,
                is_short_ref,
                entries: entries.clone(),
            };
            let bytes = b.try_to_bytes().unwrap();
            assert_eq!(SubSampleReferenceTableBox::parse(&bytes).unwrap(), b);
        }
        let short = SubSampleReferenceTableBox {
            version: 0,
            flags: 0,
            is_short_ref: true,
            entries: entries.clone(),
        }
        .try_to_bytes()
        .unwrap();
        assert_eq!(
            short,
            [
                0, 0, 0, 19, b's', b's', b'r', b't', 0, 0, 0, 0, 0x82, 0xC0, 9, 0x30, 0x12, 0x34,
                0x56
            ]
        );
    }

    fn subsample(size: u32) -> SubSampleDescriptor {
        SubSampleDescriptor {
            subsample_size: size,
            subsample_priority: 0,
            discardable: 0,
            codec_specific_parameters: 0,
        }
    }

    /// A version-0 `subsample_size` past `u16::MAX` cannot fit its wire field
    /// (#1129): unfixed, `(ss.subsample_size as u16)` silently truncated it.
    #[test]
    fn subs_v0_oversized_subsample_size_errors() {
        let subs = SubSampleInformationBox {
            version: 0,
            flags: 0,
            entries: alloc::vec![SubsEntry {
                sample_delta: 1,
                subsamples: alloc::vec![subsample(65536)],
            }],
        };
        let err = subs.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "subsample_size",
                    ..
                })
            ),
            "expected FieldOverflow for subsample_size, got {err:?}"
        );
    }

    /// The boundary: exactly `u16::MAX` still round-trips in version 0.
    #[test]
    fn subs_v0_max_subsample_size_round_trips() {
        let subs = SubSampleInformationBox {
            version: 0,
            flags: 0,
            entries: alloc::vec![SubsEntry {
                sample_delta: 1,
                subsamples: alloc::vec![subsample(65535)],
            }],
        };
        let bytes = subs.try_to_bytes().unwrap();
        let parsed = SubSampleInformationBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries[0].subsamples[0].subsample_size, 65535);
    }

    /// An entry with more than 65 535 subsamples cannot fit the 16-bit
    /// `subsample_count` field (#1129): unfixed, `.len() as u16` wrapped.
    #[test]
    fn subs_oversized_subsample_count_errors() {
        let subs = SubSampleInformationBox {
            version: 1,
            flags: 0,
            entries: alloc::vec![SubsEntry {
                sample_delta: 1,
                subsamples: (0..65536).map(|_| subsample(1)).collect(),
            }],
        };
        let err = subs.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "subsample_count",
                    ..
                })
            ),
            "expected FieldOverflow for subsample_count, got {err:?}"
        );
    }

    /// The boundary: exactly 65 535 subsamples still round-trips.
    #[test]
    fn subs_max_subsample_count_round_trips() {
        let subs = SubSampleInformationBox {
            version: 1,
            flags: 0,
            entries: alloc::vec![SubsEntry {
                sample_delta: 1,
                subsamples: (0..65535).map(|_| subsample(1)).collect(),
            }],
        };
        let bytes = subs.try_to_bytes().unwrap();
        let parsed = SubSampleInformationBox::parse(&bytes).unwrap();
        assert_eq!(parsed.entries[0].subsamples.len(), 65535);
    }

    fn subs_v2_with_csp(len: u8) -> SubSampleInformationBoxV2 {
        SubSampleInformationBoxV2 {
            flags: 0,
            is_size_16_bits: true,
            is_short_ref: true,
            reserved: 0,
            entries: alloc::vec![SubsV2Entry {
                sample_delta: 1,
                subsamples: alloc::vec![SubsV2Subsample {
                    subsample_size: 10,
                    source: SubsV2Source::Explicit(SubsampleProperties {
                        discardable: false,
                        subsample_priority: None,
                        codec_specific_parameters: Some(CodecSpecificParameters { len, value: 0 }),
                        reserved: 0,
                    }),
                }],
            }],
        }
    }

    /// `codec_specific_parameters` is 1..=4 bytes (§8.7.7.2): a zero or
    /// over-long length cannot produce a valid flags byte in either box.
    #[test]
    fn subs_v2_codec_specific_parameters_length_is_validated() {
        for len in [0u8, 5] {
            let err = subs_v2_with_csp(len).try_to_bytes().unwrap_err();
            assert!(
                matches!(err, Error::InvalidInput(_)),
                "subs csp len {len}: expected InvalidInput, got {err:?}"
            );
            let ssrt = SubSampleReferenceTableBox {
                version: 0,
                flags: 0,
                is_short_ref: true,
                entries: alloc::vec![SubsampleProperties {
                    discardable: false,
                    subsample_priority: None,
                    codec_specific_parameters: Some(CodecSpecificParameters { len, value: 0 }),
                    reserved: 0,
                }],
            };
            let err = ssrt.try_to_bytes().unwrap_err();
            assert!(
                matches!(err, Error::InvalidInput(_)),
                "ssrt csp len {len}: expected InvalidInput, got {err:?}"
            );
        }
        for len in [1u8, 4] {
            assert!(
                subs_v2_with_csp(len).try_to_bytes().is_ok(),
                "subs csp len {len} is legal"
            );
        }
    }
